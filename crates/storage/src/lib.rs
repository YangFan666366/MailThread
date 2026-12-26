//! storage：SQLite 持久化与离线缓存（S2，§8 数据模型）。
//!
//! 表结构：`account` / `folder` / `message` / `attachment` / `thread`
//! - 账号配置与凭据：凭据（密码 / OAuth2 token）用 Windows DPAPI 加密后写入 `account.secret`；
//! - 邮件与附件：`message` 缓存解析后的正文与头信息，附件落盘到 `<root>/attachments/...`，
//!   `attachment.local_path` 存相对 `<root>` 的路径（离线可读）；
//! - 对话：`thread` 存归并引擎的对话边界与星标状态；`message.thread_id` 由 `sync_threads` 写入；
//! - 状态：`message.is_read`、`thread.is_starred`、`message.folder`（收件箱/已发送/归档/垃圾箱）。
//!
//! 归并引擎（`threading`）不在本模块内运行：上层把归并结果转成 [`ThreadSync`] 后调用
//! [`Store::sync_threads`]，本模块负责稳定主键（按 `thread_key` 复用旧 id 与星标）。

mod dpapi;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

pub const FOLDER_INBOX: &str = "INBOX";
pub const FOLDER_SENT: &str = "Sent";
pub const FOLDER_ARCHIVE: &str = "Archive";
pub const FOLDER_TRASH: &str = "Trash";
pub const FOLDER_DRAFTS: &str = "Drafts";

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
    Crypto(String),
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Sqlite(e) => write!(f, "数据库错误: {e}"),
            Error::Io(e) => write!(f, "文件读写错误: {e}"),
            Error::Json(e) => write!(f, "数据格式错误: {e}"),
            Error::Crypto(e) => write!(f, "{e}"),
            Error::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Sqlite(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(e)
    }
}
impl From<Error> for String {
    fn from(e: Error) -> Self {
        e.to_string()
    }
}


pub fn sqlite_version() -> &'static str {
    rusqlite::version()
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 数据结构
// ---------------------------------------------------------------------------

/// 账号配置行（凭据不在此结构体内，见 [`Store::get_secret`]）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRow {
    pub id: i64,
    pub email: String,
    pub display_name: String,
    pub provider: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub imap_tls: bool,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_tls: bool,
    /// 明文 SMTP（无 TLS，供本地 mock 测试）
    pub smtp_plain: bool,
    /// `password` | `oauth2`
    pub auth_kind: String,
    pub oauth_token_endpoint: String,
    pub oauth_client_id: String,
    pub oauth_scope: String,
    /// 该账号的邮件签名（留空则回退到全局签名）
    pub signature: String,
    pub demo: bool,
    pub created_at: i64,
}

impl Default for AccountRow {
    fn default() -> Self {
        Self {
            id: 0,
            email: String::new(),
            display_name: String::new(),
            provider: String::new(),
            imap_host: String::new(),
            imap_port: 993,
            imap_tls: true,
            smtp_host: String::new(),
            smtp_port: 465,
            smtp_tls: true,
            smtp_plain: false,
            auth_kind: "password".into(),
            oauth_token_endpoint: String::new(),
            oauth_client_id: String::new(),
            oauth_scope: String::new(),
            signature: String::new(),
            demo: false,
            created_at: 0,
        }
    }
}

/// 凭据明文结构（DPAPI 加密前）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secret {
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub access_token_expires_at: Option<i64>,
    #[serde(default)]
    pub client_secret: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAttachment {
    pub id: i64,
    pub idx: usize,
    pub filename: Option<String>,
    pub content_type: String,
    pub size: usize,
    pub is_inline: bool,
    pub content_id: Option<String>,
    /// 相对 `<root>` 的附件文件路径（如 `attachments/1/12/0_budget.pdf`）
    pub local_path: Option<String>,
}

/// 从 SQLite 读出的消息（含缓存状态字段）。
#[derive(Debug, Clone)]
pub struct StoredMessage {
    pub id: i64,
    pub msg_key: String,
    pub folder: String,
    pub is_read: bool,
    pub is_starred: bool,
    pub thread_id: Option<i64>,
    /// 该消息在所属 IMAP 文件夹中的 UID（仅通过 IMAP 同步入库的消息有值）
    pub uid: Option<u32>,
    /// 解析后的消息（`attachments[i].data` 为空，附件字节见附件表/文件）
    pub msg: mime_core::Message,
    pub attachments: Vec<StoredAttachment>,
}

/// 一封待入库的 IMAP 拉取结果（消息 + 服务器元数据）。
#[derive(Debug, Clone)]
pub struct FetchedMessage {
    pub msg: mime_core::Message,
    /// 服务器 UID；`None` 表示非 IMAP 来源（演示数据、本地保存的已发送等）
    pub uid: Option<u32>,
    /// 服务器是否标注 `\Seen`；`None` 表示未知（收件箱新消息按未读处理）
    pub seen: Option<bool>,
}

/// [`Store::upsert_fetched`] 的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpsertReport {
    /// 与输入一一对应的 `message.id`
    pub ids: Vec<i64>,
    /// 新插入的消息数
    pub inserted: usize,
    /// 已存在、仅更新内容的消息数
    pub updated: usize,
}

/// 某账号某文件夹的 IMAP 增量同步水位（UIDVALIDITY + last_uid）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderSyncState {
    /// 服务器 `SELECT` 返回的 UIDVALIDITY
    pub uid_validity: Option<u32>,
    /// 已同步处理到的最大 UID；下次从此值 +1 开始拉取新邮件
    pub last_uid: u32,
    /// 上次 `SELECT` 返回的 UIDNEXT（诊断/校验用）
    pub uid_next: Option<u32>,
    /// 上次同步完成时间（Unix 秒）
    pub last_sync_at: i64,
}

/// 一条待回写 IMAP 的本地操作（已读/星标/归档/删除）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxItem {
    pub id: i64,
    pub account_id: i64,
    pub message_id: i64,
    /// `seen` | `starred` | `archive` | `trash`
    pub op: String,
    /// 目标状态（"1"/"0"）；归档/删除为空
    pub value: String,
    pub uid: Option<u32>,
    pub folder: String,
    pub message_id_header: Option<String>,
    pub attempts: i64,
    pub last_error: Option<String>,
}

/// 归并引擎输出到存储层的对话同步项。
#[derive(Debug, Clone)]
pub struct ThreadSync {
    /// 稳定键（取对话内最早消息的 `msg_key`）：回复追加不改变它，从而复用 thread id 与星标
    pub key: String,
    pub subject: String,
    pub participants: Vec<String>,
    pub earliest: Option<i64>,
    pub latest: Option<i64>,
    /// 对话内消息的 `message.id`
    pub message_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRow {
    pub id: i64,
    pub account_id: i64,
    pub key: String,
    pub subject: String,
    pub participants: Vec<String>,
    pub earliest: Option<i64>,
    pub latest: Option<i64>,
    pub starred: bool,
    /// 未读数：收件箱里尚未读的消息数
    pub unread_count: usize,
    pub total_count: usize,
    /// 该对话当前包含消息的文件夹集合（用于文件夹过滤）
    pub folders: Vec<String>,
}

/// 结构化搜索条件（高级搜索）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchFilter {
    /// 自由文本（FTS / LIKE）
    pub text: String,
    /// 发件人包含（地址或显示名）
    pub from: Option<String>,
    /// 主题包含
    pub subject: Option<String>,
    /// 只看带附件的邮件
    pub has_attachment: bool,
    /// Some(true)=仅未读，Some(false)=仅已读
    pub unread: Option<bool>,
    /// Some(true)=仅星标
    pub starred: Option<bool>,
    /// 早于该 Unix 时间戳（不含）
    pub before: Option<i64>,
    /// 不早于该 Unix 时间戳（含）
    pub after: Option<i64>,
}

impl SearchFilter {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.from.is_none()
            && self.subject.is_none()
            && !self.has_attachment
            && self.unread.is_none()
            && self.starred.is_none()
            && self.before.is_none()
            && self.after.is_none()
    }
}

/// 全文搜索命中（S3 F9）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    /// message.id
    pub message_id: i64,
    pub thread_id: Option<i64>,
    pub subject: String,
    /// "显示名 <地址>"（首个发件人）
    pub from: String,
    pub snippet: String,
    pub folder: String,
    pub date_timestamp: Option<i64>,
    pub is_read: bool,
    pub is_starred: bool,
}

/// 草稿行（S3：草稿文件夹）。附件元数据在 `draft_attachment` 表，文件在 `draft-attachments/` 目录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DraftRow {
    pub id: i64,
    pub account_id: i64,
    /// new | reply | replyAll | forward
    pub kind: String,
    pub reply_to: Option<i64>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    pub updated_at: i64,
}

/// 草稿附件元数据（文件存储）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftAttachmentMeta {
    pub idx: usize,
    pub filename: String,
    pub content_type: String,
    pub size: usize,
    /// 相对数据根目录的路径，如 `draft-attachments/1/5/0_budget.pdf`
    pub local_path: String,
}

/// 保存草稿时传入的附件（已解码字节）。
#[derive(Debug, Clone)]
pub struct DraftAttachmentInput {
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

// ---------------------------------------------------------------------------
// SQL 常量
// ---------------------------------------------------------------------------

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS account (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    email TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    provider TEXT NOT NULL DEFAULT '',
    imap_host TEXT NOT NULL DEFAULT '',
    imap_port INTEGER NOT NULL DEFAULT 993,
    imap_tls INTEGER NOT NULL DEFAULT 1,
    smtp_host TEXT NOT NULL DEFAULT '',
    smtp_port INTEGER NOT NULL DEFAULT 465,
    smtp_tls INTEGER NOT NULL DEFAULT 1,
    smtp_plain INTEGER NOT NULL DEFAULT 0,
    auth_kind TEXT NOT NULL DEFAULT 'password',
    oauth_token_endpoint TEXT NOT NULL DEFAULT '',
    oauth_client_id TEXT NOT NULL DEFAULT '',
    oauth_scope TEXT NOT NULL DEFAULT '',
    secret BLOB,
    demo INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    signature TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS folder (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'custom',
    UNIQUE(account_id, name)
);

CREATE TABLE IF NOT EXISTS thread (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    thread_key TEXT NOT NULL,
    subject TEXT NOT NULL DEFAULT '',
    participants_json TEXT NOT NULL DEFAULT '[]',
    earliest INTEGER,
    latest INTEGER,
    is_starred INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    UNIQUE(account_id, thread_key)
);

CREATE TABLE IF NOT EXISTS message (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    msg_key TEXT NOT NULL,
    folder TEXT NOT NULL DEFAULT 'INBOX',
    message_id TEXT,
    in_reply_to_json TEXT NOT NULL DEFAULT '[]',
    references_json TEXT NOT NULL DEFAULT '[]',
    subject TEXT,
    from_json TEXT NOT NULL DEFAULT '[]',
    reply_to_json TEXT NOT NULL DEFAULT '[]',
    to_json TEXT NOT NULL DEFAULT '[]',
    cc_json TEXT NOT NULL DEFAULT '[]',
    bcc_json TEXT NOT NULL DEFAULT '[]',
    date TEXT,
    date_timestamp INTEGER,
    body_text TEXT,
    body_html TEXT,
    is_read INTEGER NOT NULL DEFAULT 0,
    is_starred INTEGER NOT NULL DEFAULT 0,
    thread_id INTEGER,
    created_at INTEGER NOT NULL,
    uid INTEGER,
    UNIQUE(account_id, msg_key)
);

CREATE TABLE IF NOT EXISTS attachment (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    message_ref INTEGER NOT NULL REFERENCES message(id) ON DELETE CASCADE,
    idx INTEGER NOT NULL DEFAULT 0,
    filename TEXT,
    content_type TEXT NOT NULL DEFAULT 'application/octet-stream',
    size INTEGER NOT NULL DEFAULT 0,
    is_inline INTEGER NOT NULL DEFAULT 0,
    content_id TEXT,
    local_path TEXT
);

CREATE INDEX IF NOT EXISTS idx_message_account ON message(account_id);
CREATE INDEX IF NOT EXISTS idx_message_thread ON message(thread_id);
CREATE INDEX IF NOT EXISTS idx_attachment_msg ON attachment(message_ref);

-- 增量同步水位：每个账号每个 IMAP 文件夹一行（UIDVALIDITY + 已同步到的最大 UID）
CREATE TABLE IF NOT EXISTS folder_sync (
    account_id INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    folder TEXT NOT NULL,
    uid_validity INTEGER,
    last_uid INTEGER NOT NULL DEFAULT 0,
    uid_next INTEGER,
    last_sync_at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, folder)
);

-- 待回写 IMAP 的操作队列（已读/星标/归档/删除）：本地先改、后台按序回写，失败重试
CREATE TABLE IF NOT EXISTS outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL REFERENCES message(id) ON DELETE CASCADE,
    op TEXT NOT NULL,
    value TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    UNIQUE(message_id, op)
);
CREATE INDEX IF NOT EXISTS idx_outbox_account ON outbox(account_id, id);

-- S3：设置（键值）
CREATE TABLE IF NOT EXISTS setting (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- S3：草稿（可续写/发送后删除）
CREATE TABLE IF NOT EXISTS draft (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    kind TEXT NOT NULL DEFAULT 'new',
    reply_to INTEGER,
    to_json TEXT NOT NULL DEFAULT '[]',
    cc_json TEXT NOT NULL DEFAULT '[]',
    bcc_json TEXT NOT NULL DEFAULT '[]',
    subject TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL DEFAULT '',
    attachments_json TEXT NOT NULL DEFAULT '[]',
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_draft_account ON draft(account_id);

-- 草稿附件（文件存储）：字节存于 <root>/<local_path>；旧版 draft.attachments_json 里的 base64 打开时迁移
CREATE TABLE IF NOT EXISTS draft_attachment (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    draft_ref INTEGER NOT NULL REFERENCES draft(id) ON DELETE CASCADE,
    idx INTEGER NOT NULL DEFAULT 0,
    filename TEXT NOT NULL DEFAULT '',
    content_type TEXT NOT NULL DEFAULT 'application/octet-stream',
    size INTEGER NOT NULL DEFAULT 0,
    local_path TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_draft_attachment_draft ON draft_attachment(draft_ref);

-- 本地离线翻译缓存：按 消息 + 目标语言 + 模型版本 缓存译文；source_hash 校验原文/模型是否变化
CREATE TABLE IF NOT EXISTS translation_cache (
    message_id INTEGER NOT NULL,
    target_lang TEXT NOT NULL,
    model_id TEXT NOT NULL,
    source_hash TEXT NOT NULL,
    translated_text TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (message_id, target_lang, model_id)
);

-- S3：全文索引（FTS5，trigram 分词支持中文/英文子串；短查询回退 LIKE）
-- rowid = message.id；内容列冗余存储以便 MATCH 与高亮摘要。
CREATE VIRTUAL TABLE IF NOT EXISTS message_fts USING fts5(
    subject,
    body,
    sender,
    recipients,
    tokenize='trigram'
);
"#;

const ACCOUNT_COLS: &str = "id, email, display_name, provider, imap_host, imap_port, imap_tls, smtp_host, smtp_port, smtp_tls, smtp_plain, auth_kind, oauth_token_endpoint, oauth_client_id, oauth_scope, demo, created_at, signature";

const MSG_COLS: &str = "id, msg_key, folder, message_id, in_reply_to_json, references_json, subject, from_json, to_json, cc_json, bcc_json, date, date_timestamp, body_text, body_html, is_read, is_starred, thread_id, reply_to_json, uid";

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

pub struct Store {
    conn: Connection,
    root: PathBuf,
}

static MEM_COUNTER: AtomicU64 = AtomicU64::new(0);

impl Store {
    /// 打开（或创建）目录下的数据库：`<root>/mail.db` 与 `<root>/attachments/`。
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(&root)?;
        std::fs::create_dir_all(root.join("attachments"))?;
        let conn = Connection::open(root.join("mail.db"))?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        let store = Self { conn, root };
        store.conn.execute_batch(SCHEMA_SQL)?;
        store.ensure_migrations()?;
        store.migrate_legacy_draft_attachments()?;
        store.fts_backfill()?;
        Ok(store)
    }

    /// 轻量迁移：为旧库补齐后来新增的列（已存在则忽略）。
    fn ensure_migrations(&self) -> Result<()> {
        // 旧库（S3 之前）没有 reply_to_json
        let _ = self
            .conn
            .execute("ALTER TABLE message ADD COLUMN reply_to_json TEXT NOT NULL DEFAULT '[]'", []);
        // 旧库（增量同步之前）没有 uid 列；folder_sync 表由 SCHEMA_SQL 的 IF NOT EXISTS 创建
        let _ = self
            .conn
            .execute("ALTER TABLE message ADD COLUMN uid INTEGER", []);
        // 索引在 ALTER 之后建（旧库建表时还没有 uid 列）
        let _ = self.conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_message_uid ON message(account_id, folder, uid)",
            [],
        );
        // 旧库没有账号级签名（outbox 表由 SCHEMA_SQL 的 IF NOT EXISTS 创建）
        let _ = self
            .conn
            .execute("ALTER TABLE account ADD COLUMN signature TEXT NOT NULL DEFAULT ''", []);
        Ok(())
    }

    /// 内存数据库（测试用）；附件写到一个独立的临时目录。
    pub fn open_in_memory() -> Result<Self> {
        let root = std::env::temp_dir().join(format!(
            "mail-desktop-mem-{}-{}-{}",
            std::process::id(),
            now_nanos(),
            MEM_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("attachments"))?;
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        let store = Self { conn, root };
        store.conn.execute_batch(SCHEMA_SQL)?;
        store.ensure_migrations()?;
        store.migrate_legacy_draft_attachments()?;
        store.fts_backfill()?;
        Ok(store)
    }

    /// 数据根目录（数据库与附件的上级目录）。
    pub fn root(&self) -> &Path {
        &self.root
    }

    // -----------------------------------------------------------------------
    // 账号
    // -----------------------------------------------------------------------

    pub fn accounts(&self) -> Result<Vec<AccountRow>> {
        let sql = format!("SELECT {ACCOUNT_COLS} FROM account ORDER BY id");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], account_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn account(&self, id: i64) -> Result<Option<AccountRow>> {
        let sql = format!("SELECT {ACCOUNT_COLS} FROM account WHERE id = ?1");
        Ok(self
            .conn
            .query_row(&sql, params![id], account_from_row)
            .optional()?)
    }

    /// 新增账号（忽略 `row.id` / `row.created_at`；`created_at=0` 时取当前时间），返回新 id。
    /// 同时初始化该账号的 folder 表项（收件箱/已发送/归档/垃圾箱/草稿）。
    pub fn insert_account(&self, row: &AccountRow) -> Result<i64> {
        let created_at = if row.created_at != 0 {
            row.created_at
        } else {
            now_unix()
        };
        self.conn.execute(
            "INSERT INTO account (email, display_name, provider, imap_host, imap_port, imap_tls, smtp_host, smtp_port, smtp_tls, smtp_plain, auth_kind, oauth_token_endpoint, oauth_client_id, oauth_scope, demo, created_at, signature)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                row.email,
                row.display_name,
                row.provider,
                row.imap_host,
                row.imap_port as i64,
                row.imap_tls as i64,
                row.smtp_host,
                row.smtp_port as i64,
                row.smtp_tls as i64,
                row.smtp_plain as i64,
                row.auth_kind,
                row.oauth_token_endpoint,
                row.oauth_client_id,
                row.oauth_scope,
                row.demo as i64,
                created_at,
                row.signature,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        for (name, kind) in [
            (FOLDER_INBOX, "inbox"),
            (FOLDER_SENT, "sent"),
            (FOLDER_ARCHIVE, "archive"),
            (FOLDER_TRASH, "trash"),
            (FOLDER_DRAFTS, "drafts"),
        ] {
            self.conn.execute(
                "INSERT OR IGNORE INTO folder (account_id, name, kind) VALUES (?1, ?2, ?3)",
                params![id, name, kind],
            )?;
        }
        Ok(id)
    }

    pub fn update_account_imap(&self, id: i64, host: &str, port: u16, tls: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE account SET imap_host=?1, imap_port=?2, imap_tls=?3 WHERE id=?4",
            params![host, port as i64, tls as i64, id],
        )?;
        Ok(())
    }

    pub fn update_account_smtp(
        &self,
        id: i64,
        host: &str,
        port: u16,
        tls: bool,
        plain: bool,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE account SET smtp_host=?1, smtp_port=?2, smtp_tls=?3, smtp_plain=?4 WHERE id=?5",
            params![host, port as i64, tls as i64, plain as i64, id],
        )?;
        Ok(())
    }

    pub fn set_account_auth(
        &self,
        id: i64,
        auth_kind: &str,
        token_endpoint: &str,
        client_id: &str,
        scope: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE account SET auth_kind=?1, oauth_token_endpoint=?2, oauth_client_id=?3, oauth_scope=?4 WHERE id=?5",
            params![auth_kind, token_endpoint, client_id, scope, id],
        )?;
        Ok(())
    }

    /// 更新账号资料与服务器配置（不涉及认证方式与 OAuth 字段；凭据由 `set_secret` 单独更新）。
    pub fn update_account_profile(&self, row: &AccountRow) -> Result<()> {
        self.conn.execute(
            "UPDATE account SET email=?1, display_name=?2, provider=?3, signature=?4, imap_host=?5, imap_port=?6, imap_tls=?7, smtp_host=?8, smtp_port=?9, smtp_tls=?10, smtp_plain=?11 WHERE id=?12",
            params![
                row.email,
                row.display_name,
                row.provider,
                row.signature,
                row.imap_host,
                row.imap_port as i64,
                row.imap_tls as i64,
                row.smtp_host,
                row.smtp_port as i64,
                row.smtp_tls as i64,
                row.smtp_plain as i64,
                row.id,
            ],
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // IMAP 回写队列（outbox）
    // -----------------------------------------------------------------------

    /// 入队（同一消息同一操作只保留最新值）。
    pub fn enqueue_outbox(
        &self,
        account_id: i64,
        message_id: i64,
        op: &str,
        value: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO outbox (account_id, message_id, op, value, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(message_id, op) DO UPDATE SET
               value = excluded.value,
               attempts = 0,
               last_error = NULL",
            params![account_id, message_id, op, value, now_unix()],
        )?;
        Ok(())
    }

    /// 某账号待回写操作（按入队顺序）。
    pub fn outbox_items(&self, account_id: i64) -> Result<Vec<OutboxItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT o.id, o.account_id, o.message_id, o.op, o.value, m.uid, COALESCE(m.folder,''), m.message_id, o.attempts, o.last_error
             FROM outbox o LEFT JOIN message m ON m.id = o.message_id
             WHERE o.account_id = ?1 ORDER BY o.id",
        )?;
        let rows = stmt.query_map(params![account_id], |r| {
            Ok(OutboxItem {
                id: r.get(0)?,
                account_id: r.get(1)?,
                message_id: r.get(2)?,
                op: r.get(3)?,
                value: r.get(4)?,
                uid: r.get::<_, Option<i64>>(5)?.map(|v| v.max(0) as u32),
                folder: r.get(6)?,
                message_id_header: r.get(7)?,
                attempts: r.get(8)?,
                last_error: r.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 待回写集合 `(message_id, op)`，用于同步服务器标志时避免覆盖本地未回写的改动。
    pub fn outbox_pending(&self, account_id: i64) -> Result<std::collections::HashSet<(i64, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT message_id, op FROM outbox WHERE account_id = ?1")?;
        let rows = stmt.query_map(params![account_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut set = std::collections::HashSet::new();
        for r in rows {
            set.insert(r?);
        }
        Ok(set)
    }

    /// 回写成功，移出队列。
    pub fn outbox_done(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM outbox WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// 回写失败，记录错误与尝试次数（下次同步重试）。
    pub fn outbox_fail(&self, id: i64, err: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET attempts = attempts + 1, last_error = ?1 WHERE id = ?2",
            params![err.chars().take(300).collect::<String>(), id],
        )?;
        Ok(())
    }

    /// 更新消息的已读/星标状态（`None` 表示不改）；用于服务器标志回填。
    pub fn update_message_flags(
        &self,
        message_id: i64,
        read: Option<bool>,
        starred: Option<bool>,
    ) -> Result<()> {
        if let Some(r) = read {
            self.conn.execute(
                "UPDATE message SET is_read = ?1 WHERE id = ?2",
                params![r as i64, message_id],
            )?;
        }
        if let Some(st) = starred {
            self.conn.execute(
                "UPDATE message SET is_starred = ?1 WHERE id = ?2",
                params![st as i64, message_id],
            )?;
            self.conn.execute(
                "UPDATE thread SET is_starred = EXISTS(SELECT 1 FROM message WHERE thread_id = thread.id AND is_starred = 1) WHERE id = (SELECT thread_id FROM message WHERE id = ?1)",
                params![message_id],
            )?;
        }
        Ok(())
    }

    /// 备份数据：在 `dest_parent` 下创建 `MailThread-backup-<时间戳>/`，
    /// 用 SQLite `VACUUM INTO` 生成一致性数据库快照，并复制附件/草稿附件目录（不含可重新下载的翻译模型）。
    pub fn backup_to(&self, dest_parent: &Path) -> Result<PathBuf> {
        let stamp = now_unix();
        let mut folder = dest_parent.join(format!("MailThread-backup-{stamp}"));
        let mut n = 1;
        while folder.exists() {
            folder = dest_parent.join(format!("MailThread-backup-{stamp}-{n}"));
            n += 1;
        }
        std::fs::create_dir_all(&folder)?;
        let db_path = folder.join("mail.db");
        let escaped = db_path.display().to_string().replace('\'', "''");
        self.conn.execute(&format!("VACUUM INTO '{escaped}'"), [])?;
        for sub in ["attachments", "draft-attachments"] {
            let src = self.root.join(sub);
            if src.exists() {
                copy_dir_recursive(&src, &folder.join(sub))?;
            }
        }
        Ok(folder)
    }

    /// 某文件夹内最旧一封消息的时间戳（用于「加载更早」定位边界）。
    pub fn folder_oldest_timestamp(&self, account_id: i64, folder: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT MIN(COALESCE(date_timestamp, 0)) FROM message WHERE account_id = ?1 AND folder = ?2",
                params![account_id, folder],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten())
    }

    pub fn delete_account(&self, id: i64) -> Result<()> {
        // 先清理该账号的全文索引行（FTS 表不随外键级联）
        self.conn.execute(
            "DELETE FROM message_fts WHERE rowid IN (SELECT id FROM message WHERE account_id = ?1)",
            params![id],
        )?;
        self.conn.execute(
            "DELETE FROM translation_cache WHERE message_id IN (SELECT id FROM message WHERE account_id = ?1)",
            params![id],
        )?;
        self.conn
            .execute("DELETE FROM account WHERE id = ?1", params![id])?;
        for sub in ["attachments", "draft-attachments"] {
            let dir = self.root.join(sub).join(id.to_string());
            if dir.exists() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // 凭据（DPAPI 加密）
    // -----------------------------------------------------------------------

    pub fn set_secret(&self, account_id: i64, secret: &Secret) -> Result<()> {
        let json = serde_json::to_vec(secret)?;
        let enc = dpapi::protect(&json).map_err(Error::Crypto)?;
        self.conn.execute(
            "UPDATE account SET secret = ?1 WHERE id = ?2",
            params![enc, account_id],
        )?;
        Ok(())
    }

    pub fn get_secret(&self, account_id: i64) -> Result<Option<Secret>> {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT secret FROM account WHERE id = ?1",
                params![account_id],
                |r| r.get::<_, Option<Vec<u8>>>(0),
            )
            .optional()?
            .flatten();
        match blob {
            None => Ok(None),
            Some(b) => {
                let json = dpapi::unprotect(&b).map_err(Error::Crypto)?;
                Ok(Some(serde_json::from_slice(&json)?))
            }
        }
    }

    pub fn has_secret(&self, account_id: i64) -> Result<bool> {
        let v: Option<i64> = self
            .conn
            .query_row(
                "SELECT CASE WHEN secret IS NULL THEN 0 ELSE 1 END FROM account WHERE id = ?1",
                params![account_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(v.unwrap_or(0) != 0)
    }

    pub fn clear_secret(&self, account_id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE account SET secret = NULL WHERE id = ?1",
            params![account_id],
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // 消息与附件
    // -----------------------------------------------------------------------

    /// 写入（或更新）一批邮件，返回与输入顺序一致的 `message.id`。
    ///
    /// 去重键：`(account_id, msg_key)`，其中 `msg_key` 优先取规范化 Message-ID，
    /// 缺失时取主题/发件人/时间的合成哈希。已存在的消息只更新内容字段，
    /// **保留** folder / is_read / is_starred / thread_id。
    /// 新消息的 `is_read`：收件箱为未读，其它文件夹（已发送等）为已读。
    /// 新消息的附件会落盘并写入 `attachment` 表。
    pub fn upsert_messages(
        &self,
        account_id: i64,
        folder: &str,
        msgs: &[mime_core::Message],
    ) -> Result<Vec<i64>> {
        self.upsert_messages_with_seen(account_id, folder, msgs, &std::collections::HashMap::new())
    }

    /// 同 [`upsert_messages`]，另接受服务器 `\Seen` 标志（按规范化 Message-ID 索引）：
    /// 收件箱**新**消息若服务器已读则直接记为已读；已有消息仍保留本地 folder / 已读 /
    /// 星标（不回写覆盖）。
    pub fn upsert_messages_with_seen(
        &self,
        account_id: i64,
        folder: &str,
        msgs: &[mime_core::Message],
        seen: &std::collections::HashMap<String, bool>,
    ) -> Result<Vec<i64>> {
        let (ids, _, _) = self.upsert_messages_impl(
            account_id,
            folder,
            msgs.iter().map(|m| {
                let s = m.message_id.as_ref().and_then(|k| seen.get(k)).copied();
                (m, None, s)
            }),
        )?;
        Ok(ids)
    }

    /// 同 [`upsert_messages`]，额外写入每封邮件的服务器 UID 与 `\Seen` 标志（IMAP 同步用）。
    /// 已存在消息保留本地 folder / 已读 / 星标 / thread_id，仅更新内容字段并补齐 uid。
    pub fn upsert_fetched(
        &self,
        account_id: i64,
        folder: &str,
        items: &[FetchedMessage],
    ) -> Result<UpsertReport> {
        let (ids, inserted, updated) = self.upsert_messages_impl(
            account_id,
            folder,
            items.iter().map(|it| (&it.msg, it.uid, it.seen)),
        )?;
        Ok(UpsertReport {
            ids,
            inserted,
            updated,
        })
    }

    fn upsert_messages_impl<'a, I>(
        &self,
        account_id: i64,
        folder: &str,
        items: I,
    ) -> Result<(Vec<i64>, usize, usize)>
    where
        I: IntoIterator<Item = (&'a mime_core::Message, Option<u32>, Option<bool>)>,
    {
        let tx = self.conn.unchecked_transaction()?;
        let now = now_unix();
        let mut out = Vec::new();
        let mut inserted = 0usize;
        let mut updated = 0usize;
        for (m, uid, server_seen) in items {
            let key = message_key(m);
            let uid_i64 = uid.map(|u| u as i64);
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT id FROM message WHERE account_id = ?1 AND msg_key = ?2",
                    params![account_id, key],
                    |r| r.get(0),
                )
                .optional()?;
            let (id, is_new) = match existing {
                Some(id) => {
                    tx.execute(
                        "UPDATE message SET message_id=?1, in_reply_to_json=?2, references_json=?3, subject=?4, from_json=?5, to_json=?6, cc_json=?7, bcc_json=?8, date=?9, date_timestamp=?10, body_text=?11, body_html=?12, reply_to_json=?13, uid=COALESCE(?14, uid) WHERE id=?15",
                        params![
                            m.message_id,
                            serde_json::to_string(&m.in_reply_to)?,
                            serde_json::to_string(&m.references)?,
                            m.subject,
                            serde_json::to_string(&m.from)?,
                            serde_json::to_string(&m.to)?,
                            serde_json::to_string(&m.cc)?,
                            serde_json::to_string(&m.bcc)?,
                            m.date,
                            m.date_timestamp,
                            m.body_text,
                            m.body_html,
                            serde_json::to_string(&m.reply_to)?,
                            uid_i64,
                            id,
                        ],
                    )?;
                    updated += 1;
                    (id, false)
                }
                None => {
                    let is_read = if folder == FOLDER_INBOX {
                        server_seen.unwrap_or(false) as i64
                    } else {
                        1
                    };
                    tx.execute(
                        "INSERT INTO message (account_id, msg_key, folder, message_id, in_reply_to_json, references_json, subject, from_json, to_json, cc_json, bcc_json, date, date_timestamp, body_text, body_html, is_read, created_at, reply_to_json, uid)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                        params![
                            account_id,
                            key,
                            folder,
                            m.message_id,
                            serde_json::to_string(&m.in_reply_to)?,
                            serde_json::to_string(&m.references)?,
                            m.subject,
                            serde_json::to_string(&m.from)?,
                            serde_json::to_string(&m.to)?,
                            serde_json::to_string(&m.cc)?,
                            serde_json::to_string(&m.bcc)?,
                            m.date,
                            m.date_timestamp,
                            m.body_text,
                            m.body_html,
                            is_read,
                            now,
                            serde_json::to_string(&m.reply_to)?,
                            uid_i64,
                        ],
                    )?;
                    inserted += 1;
                    (tx.last_insert_rowid(), true)
                }
            };

            fts_upsert(&tx, id, m)?;

            if is_new {
                for (idx, att) in m.attachments.iter().enumerate() {
                    let rel_path = self.write_attachment_file(account_id, id, idx, att)?;
                    tx.execute(
                        "INSERT INTO attachment (message_ref, idx, filename, content_type, size, is_inline, content_id, local_path)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            id,
                            idx as i64,
                            att.filename,
                            att.content_type,
                            att.size as i64,
                            att.is_inline as i64,
                            att.content_id,
                            rel_path,
                        ],
                    )?;
                }
            }
            out.push(id);
        }
        tx.commit()?;
        Ok((out, inserted, updated))
    }

    fn write_attachment_file(
        &self,
        account_id: i64,
        message_id: i64,
        idx: usize,
        att: &mime_core::Attachment,
    ) -> Result<Option<String>> {
        if att.data.is_empty() && att.filename.is_none() && att.content_id.is_none() {
            return Ok(None);
        }
        let dir = self
            .root
            .join("attachments")
            .join(account_id.to_string())
            .join(message_id.to_string());
        std::fs::create_dir_all(&dir)?;
        let name = format!("{}_{}", idx, safe_file_name(att.filename.as_deref()));
        let rel = format!("attachments/{account_id}/{message_id}/{name}");
        std::fs::write(self.root.join(&rel), &att.data)?;
        Ok(Some(rel))
    }

    // -----------------------------------------------------------------------
    // IMAP 增量同步支持：水位、UID 列表、远端删除/重置清理
    // -----------------------------------------------------------------------

    /// 读取某账号某文件夹的同步水位；从未同步过返回 `None`。
    pub fn folder_sync(&self, account_id: i64, folder: &str) -> Result<Option<FolderSyncState>> {
        Ok(self
            .conn
            .query_row(
                "SELECT uid_validity, last_uid, uid_next, last_sync_at
                 FROM folder_sync WHERE account_id = ?1 AND folder = ?2",
                params![account_id, folder],
                |r| {
                    Ok(FolderSyncState {
                        uid_validity: r.get::<_, Option<i64>>(0)?.map(|v| v as u32),
                        last_uid: r.get::<_, i64>(1)?.max(0) as u32,
                        uid_next: r.get::<_, Option<i64>>(2)?.map(|v| v as u32),
                        last_sync_at: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// 写入（覆盖）某账号某文件夹的同步水位。
    pub fn set_folder_sync(
        &self,
        account_id: i64,
        folder: &str,
        state: &FolderSyncState,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO folder_sync (account_id, folder, uid_validity, last_uid, uid_next, last_sync_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(account_id, folder) DO UPDATE SET
                uid_validity = excluded.uid_validity,
                last_uid = excluded.last_uid,
                uid_next = excluded.uid_next,
                last_sync_at = excluded.last_sync_at",
            params![
                account_id,
                folder,
                state.uid_validity.map(|v| v as i64),
                state.last_uid as i64,
                state.uid_next.map(|v| v as i64),
                state.last_sync_at,
            ],
        )?;
        Ok(())
    }

    /// 某文件夹内已记录服务器 UID 的本地消息（`message.id`, `uid`），用于对账远端删除。
    pub fn folder_message_uids(&self, account_id: i64, folder: &str) -> Result<Vec<(i64, u32)>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, uid FROM message
             WHERE account_id = ?1 AND folder = ?2 AND uid IS NOT NULL
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![account_id, folder], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?.max(0) as u32))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 删除给定消息（远端已删除/被移走）：连带清理 FTS 索引与本地附件文件。
    /// 返回实际删除的消息条数。
    pub fn delete_messages(&self, ids: &[i64]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut targets: Vec<(i64, i64)> = Vec::new();
        let tx = self.conn.unchecked_transaction()?;
        let mut deleted = 0usize;
        for chunk in ids.chunks(400) {
            let ph = vec!["?"; chunk.len()].join(",");
            {
                let sql = format!("SELECT id, account_id FROM message WHERE id IN ({ph})");
                let mut st = tx.prepare(&sql)?;
                let rows = st.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                })?;
                for r in rows {
                    targets.push(r?);
                }
            }
            let fts_sql = format!("DELETE FROM message_fts WHERE rowid IN ({ph})");
            tx.execute(&fts_sql, rusqlite::params_from_iter(chunk.iter()))?;
            let tr_sql = format!("DELETE FROM translation_cache WHERE message_id IN ({ph})");
            tx.execute(&tr_sql, rusqlite::params_from_iter(chunk.iter()))?;
            let msg_sql = format!("DELETE FROM message WHERE id IN ({ph})");
            deleted += tx.execute(&msg_sql, rusqlite::params_from_iter(chunk.iter()))?;
        }
        tx.commit()?;
        for (id, acc) in targets {
            let dir = self
                .root
                .join("attachments")
                .join(acc.to_string())
                .join(id.to_string());
            if dir.exists() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
        Ok(deleted)
    }

    /// 清空某账号某文件夹的全部本地消息并重置其同步水位（UIDVALIDITY 变化后的重建用）。
    /// 返回清理的消息条数。其他文件夹与对话不受影响（对话由调用方重新归并）。
    pub fn clear_folder(&self, account_id: i64, folder: &str) -> Result<usize> {
        let ids: Vec<i64> = {
            let mut stmt = self.conn.prepare(
                "SELECT id FROM message WHERE account_id = ?1 AND folder = ?2 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![account_id, folder], |r| r.get::<_, i64>(0))?;
            let mut v = Vec::new();
            for r in rows {
                v.push(r?);
            }
            v
        };
        let deleted = self.delete_messages(&ids)?;
        self.conn.execute(
            "DELETE FROM folder_sync WHERE account_id = ?1 AND folder = ?2",
            params![account_id, folder],
        )?;
        Ok(deleted)
    }

    /// 单条消息（含附件元数据）。
    pub fn message(&self, message_id: i64) -> Result<Option<StoredMessage>> {
        let sql = format!("SELECT {MSG_COLS} FROM message WHERE id = ?1");
        Ok(self.query_messages(&sql, message_id)?.into_iter().next())
    }

    /// 某消息所属账号。
    pub fn message_account(&self, message_id: i64) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT account_id FROM message WHERE id = ?1",
                params![message_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?)
    }

    /// 某消息当前所属对话。
    pub fn thread_of_message(&self, message_id: i64) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT thread_id FROM message WHERE id = ?1",
                params![message_id],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten())
    }

    /// (消息数, 对话数)
    pub fn counts(&self, account_id: i64) -> Result<(usize, usize)> {
        let m: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM message WHERE account_id = ?1",
            params![account_id],
            |r| r.get(0),
        )?;
        let t: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM thread WHERE account_id = ?1",
            params![account_id],
            |r| r.get(0),
        )?;
        Ok((m.max(0) as usize, t.max(0) as usize))
    }

    /// 某账号的全部消息（按写入顺序，即先拉取的在前）。
    pub fn messages(&self, account_id: i64) -> Result<Vec<StoredMessage>> {
        let sql = format!("SELECT {MSG_COLS} FROM message WHERE account_id = ?1 ORDER BY id ASC");
        self.query_messages(&sql, account_id)
    }

    /// 某对话内的全部消息（按时间升序）。
    pub fn thread_messages(&self, thread_id: i64) -> Result<Vec<StoredMessage>> {
        let sql = format!(
            "SELECT {MSG_COLS} FROM message WHERE thread_id = ?1 ORDER BY COALESCE(date_timestamp, 0) ASC, id ASC"
        );
        self.query_messages(&sql, thread_id)
    }

    fn query_messages(&self, sql: &str, param: i64) -> Result<Vec<StoredMessage>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![param], |r| {
            let in_reply_to: Vec<String> =
                serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
            let references: Vec<String> =
                serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default();
            let from: Vec<mime_core::EmailAddress> =
                serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default();
            let to: Vec<mime_core::EmailAddress> =
                serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default();
            let cc: Vec<mime_core::EmailAddress> =
                serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default();
            let bcc: Vec<mime_core::EmailAddress> =
                serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default();
            let reply_to: Vec<mime_core::EmailAddress> =
                serde_json::from_str(&r.get::<_, String>(18)?).unwrap_or_default();
            let msg = mime_core::Message {
                message_id: r.get(3)?,
                in_reply_to,
                references,
                subject: r.get(6)?,
                from,
                reply_to,
                to,
                cc,
                bcc,
                date: r.get(11)?,
                date_timestamp: r.get(12)?,
                body_text: r.get(13)?,
                body_html: r.get(14)?,
                attachments: Vec::new(),
            };
            Ok(StoredMessage {
                id: r.get(0)?,
                msg_key: r.get(1)?,
                folder: r.get(2)?,
                is_read: r.get::<_, i64>(15)? != 0,
                is_starred: r.get::<_, i64>(16)? != 0,
                thread_id: r.get(17)?,
                uid: r.get::<_, Option<i64>>(19)?.map(|v| v.max(0) as u32),
                msg,
                attachments: Vec::new(),
            })
        })?;
        let mut msgs: Vec<StoredMessage> = Vec::new();
        for r in rows {
            msgs.push(r?);
        }
        drop(stmt);
        self.attach_metadata(&mut msgs)?;
        Ok(msgs)
    }

    /// 为消息列表补齐附件元数据（按 message.id 批量查询）。
    fn attach_metadata(&self, msgs: &mut Vec<StoredMessage>) -> Result<()> {
        if !msgs.is_empty() {
            let ids: Vec<i64> = msgs.iter().map(|m| m.id).collect();
            let placeholders = vec!["?"; ids.len()].join(",");
            let sql2 = format!(
                "SELECT id, message_ref, idx, filename, content_type, size, is_inline, content_id, local_path
                 FROM attachment WHERE message_ref IN ({placeholders}) ORDER BY message_ref, idx"
            );
            let mut stmt2 = self.conn.prepare(&sql2)?;
            let rows2 = stmt2.query_map(rusqlite::params_from_iter(ids.iter()), |r| {
                let mref: i64 = r.get(1)?;
                let att = StoredAttachment {
                    id: r.get(0)?,
                    idx: r.get::<_, i64>(2)? as usize,
                    filename: r.get(3)?,
                    content_type: r.get(4)?,
                    size: r.get::<_, i64>(5)? as usize,
                    is_inline: r.get::<_, i64>(6)? != 0,
                    content_id: r.get(7)?,
                    local_path: r.get(8)?,
                };
                Ok((mref, att))
            })?;
            let mut map: HashMap<i64, Vec<StoredAttachment>> = HashMap::new();
            for row in rows2 {
                let (mref, att) = row?;
                map.entry(mref).or_default().push(att);
            }
            for m in msgs.iter_mut() {
                if let Some(atts) = map.remove(&m.id) {
                    m.msg.attachments = atts
                        .iter()
                        .map(|a| mime_core::Attachment {
                            filename: a.filename.clone(),
                            content_type: a.content_type.clone(),
                            size: a.size,
                            content_id: a.content_id.clone(),
                            is_inline: a.is_inline,
                            data: Vec::new(),
                        })
                        .collect();
                    m.attachments = atts;
                }
            }
        }
        Ok(())
    }

    /// 读取附件字节（通过 attachment 表的本地路径）。
    pub fn attachment_bytes(&self, attachment_id: i64) -> Result<Vec<u8>> {
        let rel: Option<String> = self
            .conn
            .query_row(
                "SELECT local_path FROM attachment WHERE id = ?1",
                params![attachment_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let Some(rel) = rel else {
            return Err(Error::Other("附件没有本地文件".into()));
        };
        let path = self.root.join(&rel);
        std::fs::read(&path)
            .map_err(|e| Error::Other(format!("读取附件失败 {}: {e}", path.display())))
    }

    // -----------------------------------------------------------------------
    // 对话同步与查询
    // -----------------------------------------------------------------------

    /// 写入归并结果：按 `thread_key` 复用旧 thread id 与星标状态；
    /// 重写 `message.thread_id`；删除不再存在的 thread。
    pub fn sync_threads(&self, account_id: i64, threads: &[ThreadSync]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let now = now_unix();

        let mut old: HashMap<String, (i64, bool)> = HashMap::new();
        {
            let mut st =
                tx.prepare("SELECT id, thread_key, is_starred FROM thread WHERE account_id = ?1")?;
            let rows = st.query_map(params![account_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? != 0,
                ))
            })?;
            for row in rows {
                let (id, key, star) = row?;
                old.insert(key, (id, star));
            }
        }

        tx.execute(
            "UPDATE message SET thread_id = NULL WHERE account_id = ?1",
            params![account_id],
        )?;

        let mut kept: Vec<i64> = Vec::new();
        for t in threads {
            let id = match old.get(&t.key) {
                Some(&(id, _)) => {
                    tx.execute(
                        "UPDATE thread SET subject=?1, participants_json=?2, earliest=?3, latest=?4 WHERE id=?5",
                        params![
                            t.subject,
                            serde_json::to_string(&t.participants)?,
                            t.earliest,
                            t.latest,
                            id
                        ],
                    )?;
                    id
                }
                None => {
                    tx.execute(
                        "INSERT INTO thread (account_id, thread_key, subject, participants_json, earliest, latest, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![
                            account_id,
                            t.key,
                            t.subject,
                            serde_json::to_string(&t.participants)?,
                            t.earliest,
                            t.latest,
                            now
                        ],
                    )?;
                    tx.last_insert_rowid()
                }
            };
            kept.push(id);
            for &mid in &t.message_ids {
                tx.execute(
                    "UPDATE message SET thread_id = ?1 WHERE id = ?2 AND account_id = ?3",
                    params![id, mid, account_id],
                )?;
            }
        }

        if kept.is_empty() {
            tx.execute(
                "DELETE FROM thread WHERE account_id = ?1",
                params![account_id],
            )?;
        } else {
            let placeholders = vec!["?"; kept.len()].join(",");
            let sql =
                format!("DELETE FROM thread WHERE account_id = ? AND id NOT IN ({placeholders})");
            let mut p: Vec<&dyn rusqlite::ToSql> = vec![&account_id];
            for k in &kept {
                p.push(k);
            }
            tx.execute(&sql, p.as_slice())?;
        }

        tx.commit()?;
        Ok(())
    }

    /// 某账号的对话列表（按最新时间降序）。
    pub fn threads(&self, account_id: i64) -> Result<Vec<ThreadRow>> {
        self.threads_query("t.account_id = ?1", account_id)
    }

    /// 单个对话。
    pub fn thread(&self, thread_id: i64) -> Result<Option<ThreadRow>> {
        let mut v = self.threads_query("t.id = ?1", thread_id)?;
        Ok(v.pop())
    }

    fn threads_query(&self, filter: &str, param: i64) -> Result<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT t.id, t.account_id, t.thread_key, t.subject, t.participants_json, t.earliest, t.latest, t.is_starred
             FROM thread t WHERE {filter} ORDER BY COALESCE(t.latest, 0) DESC, t.id DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let base: Vec<ThreadRow> = stmt
            .query_map(params![param], |r| {
                let participants: Vec<String> =
                    serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
                Ok(ThreadRow {
                    id: r.get(0)?,
                    account_id: r.get(1)?,
                    key: r.get(2)?,
                    subject: r.get(3)?,
                    participants,
                    earliest: r.get(5)?,
                    latest: r.get(6)?,
                    starred: r.get::<_, i64>(7)? != 0,
                    unread_count: 0,
                    total_count: 0,
                    folders: Vec::new(),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);

        let mut out = Vec::with_capacity(base.len());
        let mut st = self.conn.prepare(
            "SELECT COUNT(*),
                    COALESCE(SUM(CASE WHEN is_read = 0 AND folder = 'INBOX' THEN 1 ELSE 0 END), 0),
                    COALESCE(GROUP_CONCAT(DISTINCT folder), '')
             FROM message WHERE thread_id = ?1",
        )?;
        for mut t in base {
            let (total, unread, folders): (i64, i64, String) =
                st.query_row(params![t.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            t.total_count = total.max(0) as usize;
            t.unread_count = unread.max(0) as usize;
            t.folders = folders
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            out.push(t);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------
    // 已读 / 星标 / 归档 / 删除
    // -----------------------------------------------------------------------

    /// 标记整个对话已读/未读，返回受影响的消息数。
    pub fn mark_thread_read(&self, thread_id: i64, read: bool) -> Result<usize> {
        let n = self.conn.execute(
            "UPDATE message SET is_read = ?1 WHERE thread_id = ?2",
            params![read as i64, thread_id],
        )?;
        Ok(n)
    }

    /// 切换对话星标，返回新状态。
    pub fn toggle_thread_star(&self, thread_id: i64) -> Result<bool> {
        let cur: Option<i64> = self
            .conn
            .query_row(
                "SELECT is_starred FROM thread WHERE id = ?1",
                params![thread_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(cur) = cur else {
            return Err(Error::Other("对话不存在".into()));
        };
        let new = if cur == 0 { 1 } else { 0 };
        self.conn.execute(
            "UPDATE thread SET is_starred = ?1 WHERE id = ?2",
            params![new, thread_id],
        )?;
        // 统一星标：对话星标同步到线程内所有消息（传统视图单封星标与此一致）
        self.conn.execute(
            "UPDATE message SET is_starred = ?1 WHERE thread_id = ?2",
            params![new, thread_id],
        )?;
        Ok(new != 0)
    }

    /// 归档：把对话里的收件箱消息移到「归档」文件夹，返回移动条数。
    pub fn archive_thread(&self, thread_id: i64) -> Result<usize> {
        let n = self.conn.execute(
            "UPDATE message SET folder = ?1 WHERE thread_id = ?2 AND folder = ?3",
            params![FOLDER_ARCHIVE, thread_id, FOLDER_INBOX],
        )?;
        Ok(n)
    }

    /// 删除：把对话里位于收件箱/归档的消息移到「垃圾箱」（不物理删除），返回移动条数。
    /// 与 [`archive_thread`] 口径一致：已发送（Sent）与草稿（Drafts）不受影响。
    pub fn trash_thread(&self, thread_id: i64) -> Result<usize> {
        let n = self.conn.execute(
            "UPDATE message SET folder = ?1 WHERE thread_id = ?2 AND folder IN (?3, ?4)",
            params![FOLDER_TRASH, thread_id, FOLDER_INBOX, FOLDER_ARCHIVE],
        )?;
        Ok(n)
    }

    // -----------------------------------------------------------------------
    // S3：消息级操作（传统视图）
    // -----------------------------------------------------------------------

    /// 某文件夹内全部消息（按时间降序，传统列表视图用）。
    pub fn folder_messages(&self, account_id: i64, folder: &str) -> Result<Vec<StoredMessage>> {
        let sql = format!(
            "SELECT {MSG_COLS} FROM message WHERE account_id = ?1 AND folder = ?2
             ORDER BY COALESCE(date_timestamp, 0) DESC, id DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![account_id, folder], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<i64>>(12)?,
                r.get::<_, Option<String>>(13)?,
                r.get::<_, Option<String>>(14)?,
                r.get::<_, i64>(15)?,
                r.get::<_, i64>(16)?,
                r.get::<_, Option<i64>>(17)?,
                r.get::<_, String>(18)?,
                r.get::<_, Option<i64>>(19)?,
            ))
        })?;
        let mut ids = Vec::new();
        for row in rows {
            let (
                id,
                msg_key,
                folder,
                message_id,
                in_reply_to_json,
                references_json,
                subject,
                from_json,
                to_json,
                cc_json,
                bcc_json,
                date,
                date_timestamp,
                body_text,
                body_html,
                is_read,
                is_starred,
                thread_id,
                reply_to_json,
                uid,
            ) = row?;
            ids.push((id, msg_key, folder, message_id, in_reply_to_json, references_json, subject, from_json, to_json, cc_json, bcc_json, date, date_timestamp, body_text, body_html, is_read, is_starred, thread_id, reply_to_json, uid));
        }
        let mut msgs: Vec<StoredMessage> = Vec::with_capacity(ids.len());
        for t in ids {
            let from: Vec<mime_core::EmailAddress> = serde_json::from_str(&t.7).unwrap_or_default();
            let to: Vec<mime_core::EmailAddress> = serde_json::from_str(&t.8).unwrap_or_default();
            let cc: Vec<mime_core::EmailAddress> = serde_json::from_str(&t.9).unwrap_or_default();
            let bcc: Vec<mime_core::EmailAddress> = serde_json::from_str(&t.10).unwrap_or_default();
            msgs.push(StoredMessage {
                id: t.0,
                msg_key: t.1,
                folder: t.2,
                is_read: t.15 != 0,
                is_starred: t.16 != 0,
                thread_id: t.17,
                uid: t.19.map(|v| v.max(0) as u32),
                msg: mime_core::Message {
                    message_id: t.3,
                    in_reply_to: serde_json::from_str(&t.4).unwrap_or_default(),
                    references: serde_json::from_str(&t.5).unwrap_or_default(),
                    subject: t.6,
                    from,
                    reply_to: serde_json::from_str(&t.18).unwrap_or_default(),
                    to,
                    cc,
                    bcc,
                    date: t.11,
                    date_timestamp: t.12,
                    body_text: t.13,
                    body_html: t.14,
                    attachments: Vec::new(),
                },
                attachments: Vec::new(),
            });
        }
        self.attach_metadata(&mut msgs)?;
        Ok(msgs)
    }

    /// 切换单条消息星标（`message.is_starred`），返回新状态。
    pub fn toggle_message_star(&self, message_id: i64) -> Result<bool> {
        let cur: Option<i64> = self
            .conn
            .query_row(
                "SELECT is_starred FROM message WHERE id = ?1",
                params![message_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(cur) = cur else {
            return Err(Error::Other("消息不存在".into()));
        };
        let new = if cur == 0 { 1 } else { 0 };
        self.conn.execute(
            "UPDATE message SET is_starred = ?1 WHERE id = ?2",
            params![new, message_id],
        )?;
        // 统一星标：线程星标 = 线程内是否还有被星标的消息
        self.conn.execute(
            "UPDATE thread SET is_starred = EXISTS(SELECT 1 FROM message WHERE thread_id = thread.id AND is_starred = 1) WHERE id = (SELECT thread_id FROM message WHERE id = ?1)",
            params![message_id],
        )?;
        Ok(new != 0)
    }

    /// 标记单条消息已读/未读。
    pub fn set_message_read(&self, message_id: i64, read: bool) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE message SET is_read = ?1 WHERE id = ?2",
            params![read as i64, message_id],
        )?;
        if n == 0 {
            return Err(Error::Other("消息不存在".into()));
        }
        Ok(())
    }

    /// 单条消息移入垃圾箱（本地状态，不物理删除）。
    pub fn trash_message(&self, message_id: i64) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE message SET folder = ?1 WHERE id = ?2",
            params![FOLDER_TRASH, message_id],
        )?;
        if n == 0 {
            return Err(Error::Other("消息不存在".into()));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // S3：设置（键值）
    // -----------------------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM setting WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO setting (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn all_settings(&self) -> Result<HashMap<String, String>> {
        let mut stmt = self.conn.prepare("SELECT key, value FROM setting")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = HashMap::new();
        for r in rows {
            let (k, v) = r?;
            out.insert(k, v);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------
    // 草稿（元数据存 SQLite；附件字节存 <root>/draft-attachments/ 文件）
    // -----------------------------------------------------------------------

    fn upsert_draft_row(conn: &Connection, d: &DraftRow) -> Result<i64> {
        let now = now_unix();
        let to = serde_json::to_string(&d.to)?;
        let cc = serde_json::to_string(&d.cc)?;
        let bcc = serde_json::to_string(&d.bcc)?;
        let exists = d.id > 0
            && conn
                .query_row("SELECT 1 FROM draft WHERE id = ?1", params![d.id], |_| Ok(()))
                .optional()?
                .is_some();
        if exists {
            conn.execute(
                "UPDATE draft SET account_id=?1, kind=?2, reply_to=?3, to_json=?4, cc_json=?5, bcc_json=?6, subject=?7, body=?8, updated_at=?9 WHERE id=?10",
                params![
                    d.account_id,
                    d.kind,
                    d.reply_to,
                    to,
                    cc,
                    bcc,
                    d.subject,
                    d.body,
                    now,
                    d.id
                ],
            )?;
            Ok(d.id)
        } else {
            conn.execute(
                "INSERT INTO draft (account_id, kind, reply_to, to_json, cc_json, bcc_json, subject, body, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    d.account_id,
                    d.kind,
                    d.reply_to,
                    to,
                    cc,
                    bcc,
                    d.subject,
                    d.body,
                    now
                ],
            )?;
            Ok(conn.last_insert_rowid())
        }
    }

    // -----------------------------------------------------------------------
    // 本地离线翻译缓存
    // -----------------------------------------------------------------------

    /// 读取译文缓存（要求 source_hash 一致，防止原文/模型版本变化后命中旧译文）。
    pub fn get_translation(
        &self,
        message_id: i64,
        target_lang: &str,
        model_id: &str,
        source_hash: &str,
    ) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT translated_text FROM translation_cache
                 WHERE message_id = ?1 AND target_lang = ?2 AND model_id = ?3 AND source_hash = ?4",
                params![message_id, target_lang, model_id, source_hash],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    /// 写入或覆盖译文缓存。
    pub fn save_translation(
        &self,
        message_id: i64,
        target_lang: &str,
        model_id: &str,
        source_hash: &str,
        translated_text: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO translation_cache (message_id, target_lang, model_id, source_hash, translated_text, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(message_id, target_lang, model_id) DO UPDATE SET
               source_hash = excluded.source_hash,
               translated_text = excluded.translated_text,
               created_at = excluded.created_at",
            params![message_id, target_lang, model_id, source_hash, translated_text, now_unix()],
        )?;
        Ok(())
    }

    /// 清空全部译文缓存，返回清理条数。
    pub fn clear_translations(&self) -> Result<usize> {
        Ok(self.conn.execute("DELETE FROM translation_cache", [])?)
    }

    /// 保存草稿元数据（不修改已有附件）：`id > 0` 且存在则更新，否则新增；返回草稿 id。
    pub fn save_draft(&self, d: &DraftRow) -> Result<i64> {
        Self::upsert_draft_row(&self.conn, d)
    }

    /// 保存草稿（元数据 + 附件文件）：`id > 0` 且存在则更新，否则新增；返回草稿 id。
    ///
    /// - 附件字节写入 `<root>/draft-attachments/<account_id>/<draft_id>/<idx>_<文件名>`；
    ///   文件名/序号/内容均未变的附件复用已有文件，不重复写盘；
    /// - 被移除或被替换的旧附件文件在提交后删除；
    /// - 旧版 `draft.attachments_json` 中的 base64 会被置为 `'[]'`。
    pub fn save_draft_with_attachments(
        &self,
        d: &DraftRow,
        attachments: &[DraftAttachmentInput],
    ) -> Result<i64> {
        let tx = self.conn.unchecked_transaction()?;
        let id = Self::upsert_draft_row(&tx, d)?;
        let existing: Vec<DraftAttachmentMeta> = {
            let mut stmt = tx.prepare(
                "SELECT idx, filename, content_type, size, local_path FROM draft_attachment
                 WHERE draft_ref = ?1 ORDER BY idx ASC",
            )?;
            let rows = stmt.query_map(params![id], |r| {
                Ok(DraftAttachmentMeta {
                    idx: r.get::<_, i64>(0)?.max(0) as usize,
                    filename: r.get(1)?,
                    content_type: r.get(2)?,
                    size: r.get::<_, i64>(3)?.max(0) as usize,
                    local_path: r.get(4)?,
                })
            })?;
            let mut v = Vec::new();
            for r in rows {
                v.push(r?);
            }
            v
        };
        let dir = self
            .root
            .join("draft-attachments")
            .join(d.account_id.to_string())
            .join(id.to_string());
        let mut keep_paths: Vec<String> = Vec::with_capacity(attachments.len());
        for (idx, att) in attachments.iter().enumerate() {
            let filename = if att.filename.trim().is_empty() {
                format!("attachment-{}", idx + 1)
            } else {
                att.filename.trim().to_string()
            };
            let content_type = if att.content_type.trim().is_empty() {
                "application/octet-stream".to_string()
            } else {
                att.content_type.clone()
            };
            let size = att.data.len();
            // 复用未变化的附件文件：同 idx、同文件名/类型/大小，且磁盘内容逐字节相同
            let reusable = existing
                .iter()
                .find(|e| {
                    e.idx == idx
                        && e.filename == filename
                        && e.content_type == content_type
                        && e.size == size
                })
                .and_then(|e| {
                    let p = self.root.join(&e.local_path);
                    match std::fs::read(&p) {
                        Ok(bytes) if bytes == att.data => Some(e.local_path.clone()),
                        _ => None,
                    }
                });
            let local_path = if let Some(p) = reusable {
                p
            } else {
                std::fs::create_dir_all(&dir)?;
                let rel = format!(
                    "draft-attachments/{}/{}/{}_{}",
                    d.account_id,
                    id,
                    idx,
                    safe_file_name(Some(&filename))
                );
                std::fs::write(self.root.join(&rel), &att.data)?;
                rel
            };
            keep_paths.push(local_path.clone());
            tx.execute(
                "DELETE FROM draft_attachment WHERE draft_ref = ?1 AND idx = ?2",
                params![id, idx as i64],
            )?;
            tx.execute(
                "INSERT INTO draft_attachment (draft_ref, idx, filename, content_type, size, local_path)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    id,
                    idx as i64,
                    filename,
                    content_type,
                    size as i64,
                    local_path
                ],
            )?;
        }
        tx.execute(
            "DELETE FROM draft_attachment WHERE draft_ref = ?1 AND idx >= ?2",
            params![id, attachments.len() as i64],
        )?;
        tx.execute(
            "UPDATE draft SET attachments_json = '[]' WHERE id = ?1",
            params![id],
        )?;
        tx.commit()?;

        // 提交后清理不再被引用的旧附件文件与空目录
        let keep: std::collections::HashSet<&str> =
            keep_paths.iter().map(String::as_str).collect();
        for old in &existing {
            if !keep.contains(old.local_path.as_str()) {
                let p = self.root.join(&old.local_path);
                if p.exists() {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        if dir.exists() {
            // 目录为空时删除，非空则保留（remove_dir 不会删非空目录）
            let _ = std::fs::remove_dir(&dir);
        }
        Ok(id)
    }

    /// 某草稿的附件元数据（按 idx 升序）。
    pub fn draft_attachments(&self, draft_id: i64) -> Result<Vec<DraftAttachmentMeta>> {
        let mut stmt = self.conn.prepare(
            "SELECT idx, filename, content_type, size, local_path FROM draft_attachment
             WHERE draft_ref = ?1 ORDER BY idx ASC",
        )?;
        let rows = stmt.query_map(params![draft_id], |r| {
            Ok(DraftAttachmentMeta {
                idx: r.get::<_, i64>(0)?.max(0) as usize,
                filename: r.get(1)?,
                content_type: r.get(2)?,
                size: r.get::<_, i64>(3)?.max(0) as usize,
                local_path: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 读取草稿附件的文件字节（路径来自 [`Store::draft_attachments`] / [`DraftAttachmentMeta::local_path`]）。
    pub fn read_draft_attachment(&self, local_path: &str) -> Result<Vec<u8>> {
        let path = self.root.join(local_path);
        std::fs::read(&path)
            .map_err(|e| Error::Other(format!("读取草稿附件失败 {}: {e}", path.display())))
    }

    /// 把旧版存在 `draft.attachments_json` 里的 base64 草稿附件迁移为文件存储 + `draft_attachment` 行。
    /// 幂等：迁移后该列写为 `'[]'`；JSON 解析失败的旧值保持原样（不丢数据）。
    fn migrate_legacy_draft_attachments(&self) -> Result<()> {
        use base64::Engine as _;
        #[derive(serde::Deserialize)]
        struct LegacyAttachment {
            #[serde(default)]
            filename: String,
            #[serde(default, rename = "contentType")]
            content_type: String,
            #[serde(default)]
            base64: String,
        }
        let rows: Vec<(i64, i64, String)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, account_id, attachments_json FROM draft
                 WHERE attachments_json IS NOT NULL AND TRIM(attachments_json) NOT IN ('', '[]')",
            )?;
            let mapped = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut v = Vec::new();
            for r in mapped {
                v.push(r?);
            }
            v
        };
        for (draft_id, account_id, json) in rows {
            let Ok(list) = serde_json::from_str::<Vec<LegacyAttachment>>(&json) else {
                continue;
            };
            let dir = self
                .root
                .join("draft-attachments")
                .join(account_id.to_string())
                .join(draft_id.to_string());
            let tx = self.conn.unchecked_transaction()?;
            // 异常中断后重试时先清掉旧的迁移行，避免重复
            tx.execute(
                "DELETE FROM draft_attachment WHERE draft_ref = ?1",
                params![draft_id],
            )?;
            for (idx, a) in list.iter().enumerate() {
                let filename = if a.filename.trim().is_empty() {
                    format!("attachment-{}", idx + 1)
                } else {
                    a.filename.trim().to_string()
                };
                let content_type = if a.content_type.trim().is_empty() {
                    "application/octet-stream".to_string()
                } else {
                    a.content_type.clone()
                };
                let data = base64::engine::general_purpose::STANDARD
                    .decode(a.base64.trim())
                    .unwrap_or_default();
                std::fs::create_dir_all(&dir)?;
                let rel = format!(
                    "draft-attachments/{}/{}/{}_{}",
                    account_id,
                    draft_id,
                    idx,
                    safe_file_name(Some(&filename))
                );
                std::fs::write(self.root.join(&rel), &data)?;
                tx.execute(
                    "INSERT INTO draft_attachment (draft_ref, idx, filename, content_type, size, local_path)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        draft_id,
                        idx as i64,
                        filename,
                        content_type,
                        data.len() as i64,
                        rel
                    ],
                )?;
            }
            tx.execute(
                "UPDATE draft SET attachments_json = '[]' WHERE id = ?1",
                params![draft_id],
            )?;
            tx.commit()?;
        }
        Ok(())
    }

    fn draft_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DraftRow> {
        Ok(DraftRow {
            id: r.get(0)?,
            account_id: r.get(1)?,
            kind: r.get(2)?,
            reply_to: r.get(3)?,
            to: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
            cc: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
            bcc: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
            subject: r.get(7)?,
            body: r.get(8)?,
            updated_at: r.get(9)?,
        })
    }

    /// 某账号草稿列表（最近修改在前）。
    pub fn drafts(&self, account_id: i64) -> Result<Vec<DraftRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account_id, kind, reply_to, to_json, cc_json, bcc_json, subject, body, updated_at
             FROM draft WHERE account_id = ?1 ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![account_id], Self::draft_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn draft(&self, id: i64) -> Result<Option<DraftRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, account_id, kind, reply_to, to_json, cc_json, bcc_json, subject, body, updated_at
                 FROM draft WHERE id = ?1",
                params![id],
                Self::draft_from_row,
            )
            .optional()?)
    }

    /// 删除草稿：级联删除 `draft_attachment` 行，并删除附件目录。
    pub fn delete_draft(&self, id: i64) -> Result<()> {
        let account_id: Option<i64> = self
            .conn
            .query_row(
                "SELECT account_id FROM draft WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        self.conn
            .execute("DELETE FROM draft WHERE id = ?1", params![id])?;
        if let Some(acc) = account_id {
            let dir = self
                .root
                .join("draft-attachments")
                .join(acc.to_string())
                .join(id.to_string());
            if dir.exists() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // S3：FTS5 全文搜索
    // -----------------------------------------------------------------------

    /// 补齐旧库/外部写入缺失的 FTS 行（打开数据库时调用，幂等）。
    fn fts_backfill(&self) -> Result<()> {
        let mut stmt = self.conn.prepare(
            "SELECT id, subject, body_text, body_html, from_json, to_json, cc_json
             FROM message WHERE id NOT IN (SELECT rowid FROM message_fts)",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        let mut pending: Vec<(i64, String, String, String, String)> = Vec::new();
        for r in rows {
            let (id, subject, body_text, body_html, from_json, to_json, cc_json) = r?;
            let body = match body_text {
                Some(t) if !t.trim().is_empty() => t,
                _ => body_html
                    .as_deref()
                    .map(html_sanitize::html_to_text)
                    .unwrap_or_default(),
            };
            let sender = addr_json_text(&from_json);
            let recipients = format!(
                "{} {}",
                addr_json_text(&to_json),
                addr_json_text(&cc_json)
            );
            pending.push((id, subject.unwrap_or_default(), body, sender, recipients));
        }
        drop(stmt);
        if pending.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        for (id, subject, body, sender, recipients) in pending {
            tx.execute(
                "INSERT INTO message_fts(rowid, subject, body, sender, recipients) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, subject, body, sender, recipients],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 本地全文搜索（主题 / 正文 / 发件人 / 收件人），返回命中消息（按相关度/时间）。
    ///
    /// - 查询长度 ≥ 3：走 FTS5 `MATCH`（trigram 分词，支持中英文子串）；
    /// - 查询长度 1–2（trigram 无法命中）或 MATCH 语法异常：回退 `LIKE` 扫描。
    pub fn search(&self, account_id: i64, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(vec![]);
        }
        let limit = limit.clamp(1, 500);
        let mut ids: Vec<i64> = Vec::new();
        let qchars = q.chars().count();
        if qchars >= 3 {
            let fts_query = format!("\"{}\"", q.replace('"', "\"\""));
            let mut stmt = self.conn.prepare(
                "SELECT m.id FROM message_fts f JOIN message m ON m.id = f.rowid
                 WHERE message_fts MATCH ?1 AND m.account_id = ?2
                 ORDER BY bm25(message_fts), m.date_timestamp DESC LIMIT ?3",
            )?;
            let res = stmt.query_map(params![fts_query, account_id, limit as i64], |r| r.get::<_, i64>(0));
            match res {
                Ok(rows) => {
                    for r in rows {
                        ids.push(r?);
                    }
                }
                Err(_) => {
                    ids.clear();
                }
            }
        }
        if ids.is_empty() {
            // 兜底：LIKE 扫描（短查询或 FTS 异常）；对 1 万封内仍应 < 1s
            let escaped = escape_like(q);
            let pat = format!("%{escaped}%");
            let mut stmt = self.conn.prepare(
                "SELECT id FROM message
                 WHERE account_id = ?1 AND (
                    COALESCE(subject, '') LIKE ?2 ESCAPE '\\'
                    OR COALESCE(body_text, '') LIKE ?2 ESCAPE '\\'
                    OR COALESCE(body_html, '') LIKE ?2 ESCAPE '\\'
                    OR from_json LIKE ?2 ESCAPE '\\'
                    OR to_json LIKE ?2 ESCAPE '\\'
                    OR cc_json LIKE ?2 ESCAPE '\\'
                 )
                 ORDER BY COALESCE(date_timestamp, 0) DESC, id DESC LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![account_id, pat, limit as i64], |r| r.get::<_, i64>(0))?;
            for r in rows {
                ids.push(r?);
            }
        }
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(sm) = self.message(id)? else {
                continue;
            };
            let m = &sm.msg;
            let body = body_plain_for_search(m);
            let sender = m
                .from
                .first()
                .map(|a| match &a.name {
                    Some(n) if !n.trim().is_empty() => format!("{} <{}>", n.trim(), a.address),
                    _ => a.address.clone(),
                })
                .unwrap_or_default();
            let subject = m.subject.clone().unwrap_or_default();
            let snippet = make_snippet(&body, &subject, q, 90);
            out.push(SearchHit {
                message_id: sm.id,
                thread_id: sm.thread_id,
                subject,
                from: sender,
                snippet,
                folder: sm.folder,
                date_timestamp: m.date_timestamp,
                is_read: sm.is_read,
                is_starred: sm.is_starred,
            });
        }
        Ok(out)
    }

    /// 高级搜索：自由文本 + `from:` / `subject:` / `has:attachment` / `is:unread` / `is:starred` /
    /// `before:` / `after:` 组合过滤（按时间倒序）。
    pub fn search_filtered(
        &self,
        account_id: i64,
        f: &SearchFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        if f.is_empty() {
            return Ok(vec![]);
        }
        let limit = limit.clamp(1, 500);
        let mut conds: Vec<String> = Vec::new();
        let mut vals: Vec<rusqlite::types::Value> = Vec::new();
        vals.push(rusqlite::types::Value::Integer(account_id));
        let text = f.text.trim();
        if !text.is_empty() {
            if text.chars().count() >= 3 {
                let escaped = text.replace('"', "\"");
                conds.push(
                    "m.id IN (SELECT rowid FROM message_fts WHERE message_fts MATCH ?)".into(),
                );
                vals.push(rusqlite::types::Value::Text(format!("\"{escaped}\"")));
            } else {
                let pat = format!("%{}%", escape_like(text));
                conds.push(
                    "(COALESCE(m.subject,'') LIKE ? ESCAPE '\\' OR COALESCE(m.body_text,'') LIKE ? ESCAPE '\\' OR COALESCE(m.body_html,'') LIKE ? ESCAPE '\\' OR m.from_json LIKE ? ESCAPE '\\' OR m.to_json LIKE ? ESCAPE '\\' OR m.cc_json LIKE ? ESCAPE '\\')".into(),
                );
                for _ in 0..6 {
                    vals.push(rusqlite::types::Value::Text(pat.clone()));
                }
            }
        }
        if let Some(from) = f.from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let pat = format!("%{}%", from.to_lowercase().replace('%', ""));
            conds.push("LOWER(COALESCE(m.from_json,'')) LIKE ?".into());
            vals.push(rusqlite::types::Value::Text(pat));
        }
        if let Some(subj) = f.subject.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let pat = format!("%{}%", subj.replace('%', ""));
            conds.push("COALESCE(m.subject,'') LIKE ? ESCAPE '\\'".into());
            vals.push(rusqlite::types::Value::Text(pat));
        }
        if f.has_attachment {
            conds.push("EXISTS(SELECT 1 FROM attachment a WHERE a.message_ref = m.id)".into());
        }
        if let Some(unread) = f.unread {
            conds.push(if unread {
                "m.is_read = 0".into()
            } else {
                "m.is_read = 1".into()
            });
        }
        if let Some(starred) = f.starred {
            conds.push(if starred {
                "m.is_starred = 1".into()
            } else {
                "m.is_starred = 0".into()
            });
        }
        if let Some(before) = f.before {
            conds.push("COALESCE(m.date_timestamp, 0) < ?".into());
            vals.push(rusqlite::types::Value::Integer(before));
        }
        if let Some(after) = f.after {
            conds.push("COALESCE(m.date_timestamp, 0) >= ?".into());
            vals.push(rusqlite::types::Value::Integer(after));
        }
        if conds.is_empty() {
            return Ok(vec![]);
        }
        let sql = format!(
            "SELECT m.id FROM message m WHERE m.account_id = ? AND {} ORDER BY COALESCE(m.date_timestamp, 0) DESC, m.id DESC LIMIT ?",
            conds.join(" AND ")
        );
        vals.push(rusqlite::types::Value::Integer(limit as i64));
        let mut ids: Vec<i64> = Vec::new();
        {
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(vals.iter()), |r| r.get::<_, i64>(0))?;
            for r in rows {
                ids.push(r?);
            }
        }
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(sm) = self.message(id)? else { continue };
            let m = &sm.msg;
            let body = body_plain_for_search(m);
            let sender = m
                .from
                .first()
                .map(|a| match &a.name {
                    Some(n) if !n.trim().is_empty() => format!("{} <{}>", n.trim(), a.address),
                    _ => a.address.clone(),
                })
                .unwrap_or_default();
            let subject = m.subject.clone().unwrap_or_default();
            let snippet = make_snippet(&body, &subject, text, 90);
            out.push(SearchHit {
                message_id: sm.id,
                thread_id: sm.thread_id,
                subject,
                from: sender,
                snippet,
                folder: sm.folder,
                date_timestamp: m.date_timestamp,
                is_read: sm.is_read,
                is_starred: sm.is_starred,
            });
        }
        Ok(out)
    }
}

/// 递归复制目录（覆盖同名文件），用于数据备份。
fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// 将消息写入 FTS 索引（先删后插，保证更新一致）。
fn fts_upsert(conn: &Connection, id: i64, m: &mime_core::Message) -> Result<()> {
    conn.execute("DELETE FROM message_fts WHERE rowid = ?1", params![id])?;
    let subject = m.subject.clone().unwrap_or_default();
    let body = body_plain_for_search(m);
    let sender = m
        .from
        .iter()
        .map(|a| match &a.name {
            Some(n) if !n.trim().is_empty() => format!("{} {}", n.trim(), a.address),
            _ => a.address.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ");
    let recipients = m
        .to
        .iter()
        .chain(m.cc.iter())
        .map(|a| match &a.name {
            Some(n) if !n.trim().is_empty() => format!("{} {}", n.trim(), a.address),
            _ => a.address.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ");
    conn.execute(
        "INSERT INTO message_fts(rowid, subject, body, sender, recipients) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, subject, body, sender, recipients],
    )?;
    Ok(())
}

/// 用于索引/摘要的纯文本正文：优先 `body_text`，否则从 HTML 提取纯文本。
fn body_plain_for_search(m: &mime_core::Message) -> String {
    match &m.body_text {
        Some(t) if !t.trim().is_empty() => t.clone(),
        _ => m
            .body_html
            .as_deref()
            .map(html_sanitize::html_to_text)
            .unwrap_or_default(),
    }
}

/// 地址 JSON（`[{"name","address"}]`）→ 可搜索文本。
fn addr_json_text(json: &str) -> String {
    let addrs: Vec<mime_core::EmailAddress> = serde_json::from_str(json).unwrap_or_default();
    addrs
        .iter()
        .map(|a| match &a.name {
            Some(n) if !n.trim().is_empty() => format!("{} {}", n.trim(), a.address),
            _ => a.address.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn escape_like(q: &str) -> String {
    let mut out = String::with_capacity(q.len());
    for c in q.chars() {
        match c {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// 生成命中摘要（围绕首次出现位置截取约 `max_chars` 个字符）。
fn make_snippet(body: &str, subject: &str, query: &str, max_chars: usize) -> String {
    let text: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = text.to_lowercase();
    let q_lower = query.to_lowercase();
    let byte_pos = lower.find(&q_lower);
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return subject.chars().take(max_chars).collect();
    }
    let (start, end) = if let Some(bp) = byte_pos {
        // byte_pos 在 lower 中；需要换算为字符下标（lower 与 text 字符数一致时成立）
        let ci = lower[..bp].chars().count();
        let qlen = q_lower.chars().count();
        let s = ci.saturating_sub(max_chars / 3);
        let e = (ci + qlen + max_chars / 2).min(chars.len());
        (s, e)
    } else {
        (0, max_chars.min(chars.len()))
    };
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(chars[start..end].iter());
    if end < chars.len() {
        out.push('…');
    }
    out
}

// ---------------------------------------------------------------------------
// 辅助
// ---------------------------------------------------------------------------

fn account_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AccountRow> {
    Ok(AccountRow {
        id: r.get(0)?,
        email: r.get(1)?,
        display_name: r.get(2)?,
        provider: r.get(3)?,
        imap_host: r.get(4)?,
        imap_port: r.get::<_, i64>(5)? as u16,
        imap_tls: r.get::<_, i64>(6)? != 0,
        smtp_host: r.get(7)?,
        smtp_port: r.get::<_, i64>(8)? as u16,
        smtp_tls: r.get::<_, i64>(9)? != 0,
        smtp_plain: r.get::<_, i64>(10)? != 0,
        auth_kind: r.get(11)?,
        oauth_token_endpoint: r.get(12)?,
        oauth_client_id: r.get(13)?,
        oauth_scope: r.get(14)?,
        demo: r.get::<_, i64>(15)? != 0,
        created_at: r.get(16)?,
        signature: r.get::<_, Option<String>>(17)?.unwrap_or_default(),
    })
}

/// 去重键：优先取规范化 Message-ID；缺失时用主题/发件人/时间/正文长度的合成哈希。
pub fn message_key(m: &mime_core::Message) -> String {
    if let Some(raw) = m.message_id.as_deref() {
        if let Some(id) = threading::normalize_message_id(raw) {
            return format!("mid:{id}");
        }
    }
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    m.subject.hash(&mut h);
    m.date_timestamp.hash(&mut h);
    m.from.first().map(|a| a.address.as_str()).hash(&mut h);
    m.to.first().map(|a| a.address.as_str()).hash(&mut h);
    m.body_text.as_deref().unwrap_or("").len().hash(&mut h);
    format!("syn:{:016x}", h.finish())
}

fn safe_file_name(name: Option<&str>) -> String {
    let Some(raw) = name else {
        return "attachment.bin".into();
    };
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(80)
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').to_string();
    if trimmed.is_empty() {
        "attachment.bin".into()
    } else {
        trimmed
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(address: &str) -> mime_core::EmailAddress {
        mime_core::EmailAddress {
            name: None,
            address: address.into(),
        }
    }

    fn sample_msg(id: &str, subject: &str, ts: i64) -> mime_core::Message {
        mime_core::Message {
            message_id: Some(id.into()),
            in_reply_to: vec![],
            references: vec![],
            subject: Some(subject.into()),
            from: vec![mime_core::EmailAddress {
                name: Some("Bob".into()),
                address: "bob@example.com".into(),
            }],
            reply_to: vec![],
            to: vec![addr("alice@example.com")],
            cc: vec![],
            bcc: vec![],
            date: Some("2026-12-21T10:00:00+08:00".into()),
            date_timestamp: Some(ts),
            body_text: Some("hello".into()),
            body_html: None,
            attachments: vec![],
        }
    }

    fn sample_account(email: &str) -> AccountRow {
        AccountRow {
            email: email.into(),
            display_name: "Alice".into(),
            provider: "测试".into(),
            imap_host: "imap.example.com".into(),
            imap_port: 993,
            imap_tls: true,
            smtp_host: "smtp.example.com".into(),
            smtp_port: 465,
            ..Default::default()
        }
    }

    #[test]
    fn account_and_secret_are_persisted_and_encrypted() {
        let store = Store::open_in_memory().unwrap();
        let id = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        let acc = store.account(id).unwrap().unwrap();
        assert_eq!(acc.email, "alice@example.com");
        assert_eq!(acc.imap_port, 993);
        assert!(!store.has_secret(id).unwrap());

        let secret = Secret {
            password: Some("app-password-123".into()),
            refresh_token: Some("refresh-xyz".into()),
            ..Default::default()
        };
        store.set_secret(id, &secret).unwrap();
        assert!(store.has_secret(id).unwrap());
        assert_eq!(store.get_secret(id).unwrap().unwrap(), secret);

        // 数据库中的原始 BLOB 不得出现明文
        let blob: Vec<u8> = store
            .conn
            .query_row(
                "SELECT secret FROM account WHERE id=?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!blob.windows(9).any(|w| w == b"app-passw"));
        assert!(!blob.windows(7).any(|w| w == b"refresh"));

        store.delete_account(id).unwrap();
        assert!(store.accounts().unwrap().is_empty());
        let folders: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM folder WHERE account_id=?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(folders, 0, "账号删除应级联清理 folder");
    }

    #[test]
    fn messages_upsert_dedup_and_attachments_on_disk() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();

        let mut m = sample_msg("att-1@example.com", "With attachment", 1000);
        m.attachments.push(mime_core::Attachment {
            filename: Some("report.pdf".into()),
            content_type: "application/pdf".into(),
            size: 5,
            content_id: None,
            is_inline: false,
            data: b"HELLO".to_vec(),
        });
        let ids1 = store.upsert_messages(acc, FOLDER_INBOX, &[m.clone()]).unwrap();
        let ids2 = store.upsert_messages(acc, FOLDER_INBOX, &[m.clone()]).unwrap();
        assert_eq!(ids1, ids2, "同一 Message-ID 重复写入应复用同一行");

        let msgs = store.messages(acc).unwrap();
        assert_eq!(msgs.len(), 1);
        let sm = &msgs[0];
        assert!(!sm.is_read);
        assert_eq!(sm.attachments.len(), 1);
        assert_eq!(sm.attachments[0].filename.as_deref(), Some("report.pdf"));
        assert_eq!(sm.msg.attachments.len(), 1);
        let rel = sm.attachments[0].local_path.as_deref().unwrap();
        assert!(rel.starts_with("attachments/"));
        assert!(store.root().join(rel).exists(), "附件应落盘");
        assert_eq!(
            store.attachment_bytes(sm.attachments[0].id).unwrap(),
            b"HELLO"
        );

        // 已发件箱消息默认已读
        let sent = store
            .upsert_messages(
                acc,
                FOLDER_SENT,
                &[sample_msg("sent-1@example.com", "Sent", 2000)],
            )
            .unwrap();
        let msgs = store.messages(acc).unwrap();
        let s = msgs.iter().find(|m| m.id == sent[0]).unwrap();
        assert!(s.is_read);
        assert_eq!(s.folder, FOLDER_SENT);
    }

    #[test]
    fn reopening_database_keeps_offline_cache() {
        let root = std::env::temp_dir().join(format!(
            "mail-desktop-open-test-{}-{}",
            std::process::id(),
            now_nanos()
        ));
        let (acc, tid, att_id) = {
            let store = Store::open(&root).unwrap();
            let acc = store
                .insert_account(&sample_account("alice@example.com"))
                .unwrap();
            let mut m = sample_msg("persist-1@example.com", "Persist", 1000);
            m.attachments.push(mime_core::Attachment {
                filename: Some("a.txt".into()),
                content_type: "text/plain".into(),
                size: 2,
                content_id: None,
                is_inline: false,
                data: b"hi".to_vec(),
            });
            let mid = store.upsert_messages(acc, FOLDER_INBOX, &[m]).unwrap()[0];
            store
                .sync_threads(
                    acc,
                    &[ThreadSync {
                        key: "mid:persist-1@example.com".into(),
                        subject: "Persist".into(),
                        participants: vec!["bob@example.com".into()],
                        earliest: Some(1000),
                        latest: Some(1000),
                        message_ids: vec![mid],
                    }],
                )
                .unwrap();
            let t = store.threads(acc).unwrap();
            assert_eq!(t.len(), 1);
            let att = store.messages(acc).unwrap()[0].attachments[0].id;
            (acc, t[0].id, att)
        };
        // 模拟重启后重新打开
        let store2 = Store::open(&root).unwrap();
        assert_eq!(store2.accounts().unwrap().len(), 1);
        assert_eq!(store2.messages(acc).unwrap().len(), 1);
        let ts = store2.threads(acc).unwrap();
        assert_eq!(ts.len(), 1);
        assert_eq!(ts[0].id, tid);
        assert_eq!(store2.attachment_bytes(att_id).unwrap(), b"hi");
        drop(store2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn threads_sync_preserves_star_and_counts_unread() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        let m1 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("m1@x", "Budget", 100)])
            .unwrap()[0];
        let m2 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("m2@x", "Re: Budget", 200)])
            .unwrap()[0];
        let m3 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("m3@x", "Other", 300)])
            .unwrap()[0];

        store
            .sync_threads(
                acc,
                &[
                    ThreadSync {
                        key: "mid:m1@x".into(),
                        subject: "Budget".into(),
                        participants: vec!["bob@example.com".into()],
                        earliest: Some(100),
                        latest: Some(200),
                        message_ids: vec![m1, m2],
                    },
                    ThreadSync {
                        key: "mid:m3@x".into(),
                        subject: "Other".into(),
                        participants: vec!["carol@example.com".into()],
                        earliest: Some(300),
                        latest: Some(300),
                        message_ids: vec![m3],
                    },
                ],
            )
            .unwrap();

        let ts = store.threads(acc).unwrap();
        assert_eq!(ts.len(), 2);
        let budget = ts.iter().find(|t| t.subject == "Budget").unwrap();
        assert_eq!(budget.unread_count, 2);
        assert_eq!(budget.total_count, 2);
        assert_eq!(budget.folders, vec!["INBOX".to_string()]);
        assert!(!budget.starred);

        store.mark_thread_read(budget.id, true).unwrap();
        let ts = store.threads(acc).unwrap();
        assert_eq!(
            ts.iter().find(|t| t.id == budget.id).unwrap().unread_count,
            0
        );

        assert!(store.toggle_thread_star(budget.id).unwrap());
        let tid_before = budget.id;

        // 追加一封新回复后重新归并：thread id 与星标保持，未读 +1
        let m4 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("m4@x", "Re: Budget", 400)])
            .unwrap()[0];
        store
            .sync_threads(
                acc,
                &[
                    ThreadSync {
                        key: "mid:m1@x".into(),
                        subject: "Budget".into(),
                        participants: vec!["bob@example.com".into()],
                        earliest: Some(100),
                        latest: Some(400),
                        message_ids: vec![m1, m2, m4],
                    },
                    ThreadSync {
                        key: "mid:m3@x".into(),
                        subject: "Other".into(),
                        participants: vec!["carol@example.com".into()],
                        earliest: Some(300),
                        latest: Some(300),
                        message_ids: vec![m3],
                    },
                ],
            )
            .unwrap();
        let ts = store.threads(acc).unwrap();
        let budget = ts.iter().find(|t| t.subject == "Budget").unwrap();
        assert_eq!(budget.id, tid_before);
        assert!(budget.starred, "重新归并后星标必须保留");
        assert_eq!(budget.unread_count, 1);
        assert_eq!(budget.latest, Some(400));

        // thread_messages 按时间升序
        let ms = store.thread_messages(budget.id).unwrap();
        let times: Vec<i64> = ms.iter().map(|m| m.msg.date_timestamp.unwrap()).collect();
        assert_eq!(times, vec![100, 200, 400]);
    }

    #[test]
    fn archive_and_trash_change_folders() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        let m1 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("a1@x", "To archive", 100)])
            .unwrap()[0];
        let m2 = store
            .upsert_messages(acc, FOLDER_SENT, &[sample_msg("a2@x", "Re: To archive", 200)])
            .unwrap()[0];
        store
            .sync_threads(
                acc,
                &[ThreadSync {
                    key: "mid:a1@x".into(),
                    subject: "To archive".into(),
                    participants: vec!["bob@example.com".into()],
                    earliest: Some(100),
                    latest: Some(200),
                    message_ids: vec![m1, m2],
                }],
            )
            .unwrap();
        let tid = store.threads(acc).unwrap()[0].id;

        let moved = store.archive_thread(tid).unwrap();
        assert_eq!(moved, 1, "只移动收件箱消息");
        let t = store.thread(tid).unwrap().unwrap();
        assert_eq!(t.unread_count, 0);
        assert!(t.folders.contains(&FOLDER_ARCHIVE.to_string()));
        assert!(t.folders.contains(&FOLDER_SENT.to_string()));
        let ms = store.thread_messages(tid).unwrap();
        assert_eq!(
            ms.iter().find(|m| m.id == m1).unwrap().folder,
            FOLDER_ARCHIVE
        );

        let moved = store.trash_thread(tid).unwrap();
        assert_eq!(moved, 1, "只移动收件箱/归档消息，Sent 不动");
        let t = store.thread(tid).unwrap().unwrap();
        assert!(t.folders.contains(&FOLDER_TRASH.to_string()));
        assert!(t.folders.contains(&FOLDER_SENT.to_string()));
        assert!(!t.folders.contains(&FOLDER_ARCHIVE.to_string()));
        assert_eq!(
            store.message(m2).unwrap().unwrap().folder,
            FOLDER_SENT,
            "已发送副本不进垃圾箱"
        );
    }

    #[test]
    fn message_key_uses_normalized_id_or_synthetic() {
        let m = sample_msg("<abc@example.com>", "Subject", 1);
        assert_eq!(message_key(&m), "mid:abc@example.com");
        let mut m2 = m.clone();
        m2.message_id = None;
        assert!(message_key(&m2).starts_with("syn:"));
        assert_ne!(message_key(&m2), message_key(&m));
    }

    // -----------------------------------------------------------------------
    // S3：全文搜索 / 设置 / 草稿 / 消息级操作
    // -----------------------------------------------------------------------

    #[test]
    fn search_fts_long_query_and_like_short_query() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        let mut m1 = sample_msg("s1@x", "Q1 预算复核", 100);
        m1.body_text = Some("请复核市场部预算与研发预算，附件为草稿。".into());
        let mut m2 = sample_msg("s2@x", "Weekly invoice", 200);
        m2.body_text = Some("Please review the attached invoice before Friday.".into());
        m2.from = vec![mime_core::EmailAddress {
            name: Some("Bob Lin".into()),
            address: "bob@acme.io".into(),
        }];
        m2.to = vec![addr("alice@example.com")];
        let mut m3 = sample_msg("s3@x", "HTML 新闻", 300);
        m3.body_text = None;
        m3.body_html = Some("<p>本周要闻：<b>发票</b>系统升级</p>".into());
        let ids = store
            .upsert_messages(acc, FOLDER_INBOX, &[m1.clone(), m2.clone(), m3.clone()])
            .unwrap();

        // 长查询（≥3 字符）走 FTS5 MATCH
        let hits = store.search(acc, "市场部预算", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[0]);
        assert!(hits[0].snippet.contains("市场部预算"));
        assert_eq!(hits[0].folder, FOLDER_INBOX);

        let hits = store.search(acc, "attached invoice", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[1]);
        assert_eq!(hits[0].from, "Bob Lin <bob@acme.io>");

        // 发件人地址也可搜
        let hits = store.search(acc, "bob@acme.io", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[1]);

        // 短查询（1–2 字符）回退 LIKE
        let hits = store.search(acc, "预算", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[0]);

        // 仅 HTML 正文的邮件：从 HTML 提取纯文本后入库检索
        let hits = store.search(acc, "要闻", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[2]);
        let hits = store.search(acc, "系统升级", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[2]);

        // 无命中与 LIKE 通配符转义
        assert!(store.search(acc, "不存在的关键字xyz", 10).unwrap().is_empty());
        assert!(store.search(acc, "%", 10).unwrap().is_empty());
        assert!(store.search(acc, "   ", 10).unwrap().is_empty());

        // 更新正文后索引同步
        let mut m1b = m1.clone();
        m1b.body_text = Some("已更新：预算已通过".into());
        store.upsert_messages(acc, FOLDER_INBOX, &[m1b]).unwrap();
        assert!(store.search(acc, "市场部预算", 10).unwrap().is_empty());
        assert_eq!(store.search(acc, "已更新", 10).unwrap().len(), 1);

        // 删除账号级联清理 FTS
        store.delete_account(acc).unwrap();
        assert!(store.search(acc, "invoice", 10).unwrap().is_empty());
    }

    #[test]
    fn fts_backfills_pre_existing_rows_on_open() {
        let root = std::env::temp_dir().join(format!(
            "mail-desktop-fts-backfill-{}-{}",
            std::process::id(),
            now_nanos()
        ));
        let (acc, _mid) = {
            let store = Store::open(&root).unwrap();
            let acc = store
                .insert_account(&sample_account("alice@example.com"))
                .unwrap();
            let mut m = sample_msg("legacy-1@x", "Legacy 归档说明", 1000);
            m.body_text = Some("这是一封升级前就存在的邮件 legacy marker".into());
            let mid = store.upsert_messages(acc, FOLDER_INBOX, &[m]).unwrap()[0];
            (acc, mid)
        };
        // 模拟 S2 旧库（没有 FTS 行）
        {
            let conn = Connection::open(root.join("mail.db")).unwrap();
            conn.execute("DELETE FROM message_fts", []).unwrap();
            assert_eq!(
                conn.query_row("SELECT COUNT(*) FROM message_fts", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
        let reopened = Store::open(&root).unwrap();
        let hits = reopened.search(acc, "legacy marker", 10).unwrap();
        assert_eq!(hits.len(), 1);
        let hits = reopened.search(acc, "说明", 10).unwrap();
        assert_eq!(hits.len(), 1);
        drop(reopened);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn old_database_migrates_uid_column_and_folder_sync_table() {
        let root = std::env::temp_dir().join(format!(
            "mail-desktop-sync-migrate-{}-{}",
            std::process::id(),
            now_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        // 模拟增量同步之前的旧库：message 既没有 reply_to_json 也没有 uid，也没有 folder_sync 表
        {
            let conn = Connection::open(root.join("mail.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE message (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    account_id INTEGER NOT NULL,
                    msg_key TEXT NOT NULL,
                    folder TEXT NOT NULL DEFAULT 'INBOX',
                    message_id TEXT,
                    in_reply_to_json TEXT NOT NULL DEFAULT '[]',
                    references_json TEXT NOT NULL DEFAULT '[]',
                    subject TEXT,
                    from_json TEXT NOT NULL DEFAULT '[]',
                    to_json TEXT NOT NULL DEFAULT '[]',
                    cc_json TEXT NOT NULL DEFAULT '[]',
                    bcc_json TEXT NOT NULL DEFAULT '[]',
                    date TEXT,
                    date_timestamp INTEGER,
                    body_text TEXT,
                    body_html TEXT,
                    is_read INTEGER NOT NULL DEFAULT 0,
                    is_starred INTEGER NOT NULL DEFAULT 0,
                    thread_id INTEGER,
                    created_at INTEGER NOT NULL,
                    UNIQUE(account_id, msg_key)
                );",
            )
            .unwrap();
        }
        let store = Store::open(&root).unwrap();
        let cols: Vec<String> = {
            let mut stmt = store.conn.prepare("PRAGMA table_info(message)").unwrap();
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            rows
        };
        assert!(cols.iter().any(|c| c == "reply_to_json"), "旧库补齐 reply_to_json");
        assert!(cols.iter().any(|c| c == "uid"), "旧库补齐 uid 列");
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        // 新表与旧库兼容：可写入 UID 并保存水位
        let rep = store
            .upsert_fetched(
                acc,
                FOLDER_INBOX,
                &[FetchedMessage {
                    msg: sample_msg("mig-1@x", "Migrated", 100),
                    uid: Some(21),
                    seen: Some(true),
                }],
            )
            .unwrap();
        assert_eq!((rep.inserted, rep.updated), (1, 0));
        assert_eq!(store.message(rep.ids[0]).unwrap().unwrap().uid, Some(21));
        let st = FolderSyncState {
            uid_validity: Some(9),
            last_uid: 21,
            uid_next: Some(22),
            last_sync_at: 123,
        };
        store.set_folder_sync(acc, FOLDER_INBOX, &st).unwrap();
        assert_eq!(store.folder_sync(acc, FOLDER_INBOX).unwrap(), Some(st));
        drop(store);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_are_key_value_persisted() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.get_setting("theme").unwrap(), None);
        store.set_setting("theme", "dark").unwrap();
        store.set_setting("theme", "light").unwrap();
        assert_eq!(store.get_setting("theme").unwrap().as_deref(), Some("light"));
        store.set_setting("remote_images", "block").unwrap();
        let all = store.all_settings().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all.get("remote_images").map(String::as_str), Some("block"));
    }

    #[test]
    fn drafts_crud_and_account_cascade() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        let draft = DraftRow {
            account_id: acc,
            kind: "reply".into(),
            reply_to: Some(42),
            to: vec!["bob@acme.io".into()],
            cc: vec!["carol@mail.org".into()],
            bcc: vec![],
            subject: "Re: Q1".into(),
            body: "初稿".into(),
            ..Default::default()
        };
        let id = store.save_draft(&draft).unwrap();
        assert!(id > 0);
        let got = store.draft(id).unwrap().unwrap();
        assert_eq!(got.subject, "Re: Q1");
        assert_eq!(got.to, vec!["bob@acme.io".to_string()]);
        assert!(got.updated_at > 0);

        // 更新同一草稿
        let mut edit = got.clone();
        edit.body = "修改后的草稿".into();
        let id2 = store.save_draft(&edit).unwrap();
        assert_eq!(id2, id);
        assert_eq!(store.drafts(acc).unwrap().len(), 1);
        assert_eq!(store.draft(id).unwrap().unwrap().body, "修改后的草稿");

        // 删除
        store.delete_draft(id).unwrap();
        assert!(store.draft(id).unwrap().is_none());
        assert!(store.drafts(acc).unwrap().is_empty());

        // 账号删除级联清理草稿
        let mut d2 = draft.clone();
        d2.subject = "待删除账号的草稿".into();
        let id3 = store.save_draft(&d2).unwrap();
        assert!(store.draft(id3).unwrap().is_some());
        store.delete_account(acc).unwrap();
        assert!(store.draft(id3).unwrap().is_none());
    }

    #[test]
    fn draft_attachments_are_file_backed_and_cleaned_up() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        let draft = DraftRow {
            account_id: acc,
            kind: "new".into(),
            subject: "带附件的草稿".into(),
            body: "初稿".into(),
            ..Default::default()
        };
        let atts = vec![
            DraftAttachmentInput {
                filename: "预算表.xlsx".into(),
                content_type: "application/vnd.ms-excel".into(),
                data: b"PK\x03\x04sheet".to_vec(),
            },
            DraftAttachmentInput {
                filename: "notes.txt".into(),
                content_type: "text/plain".into(),
                data: b"hello draft".to_vec(),
            },
        ];
        let id = store.save_draft_with_attachments(&draft, &atts).unwrap();
        let metas = store.draft_attachments(id).unwrap();
        assert_eq!(metas.len(), 2);
        assert_eq!(metas[0].idx, 0);
        assert_eq!(metas[0].filename, "预算表.xlsx");
        assert_eq!(metas[0].content_type, "application/vnd.ms-excel");
        assert_eq!(metas[0].size, 9);
        assert!(
            metas[0]
                .local_path
                .starts_with(&format!("draft-attachments/{acc}/{id}/")),
            "附件文件路径应在 draft-attachments/<账号>/<草稿>/ 下: {}",
            metas[0].local_path
        );
        assert_eq!(
            store.read_draft_attachment(&metas[0].local_path).unwrap(),
            b"PK\x03\x04sheet"
        );
        let path0 = store.root().join(&metas[0].local_path);
        let path1 = store.root().join(&metas[1].local_path);
        assert!(path0.exists() && path1.exists());
        // SQLite 的 draft 行只留 '[]'，不再保存 base64 数据
        let raw_json: String = store
            .conn
            .query_row(
                "SELECT attachments_json FROM draft WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(raw_json, "[]");
        let db_bytes = std::fs::read(store.root().join("mail.db")).unwrap_or_default();
        assert!(
            !db_bytes.windows(9).any(|w| w == b"PK\x03\x04sheet"),
            "数据库文件里不应出现附件原始字节"
        );

        // 仅改正文时复用已有文件（路径不变、内容不变）
        let edit = DraftRow {
            id,
            body: "改过正文".into(),
            ..draft.clone()
        };
        let same = store.save_draft_with_attachments(&edit, &atts).unwrap();
        assert_eq!(same, id);
        let metas_same = store.draft_attachments(id).unwrap();
        assert_eq!(metas_same[0].local_path, metas[0].local_path);
        assert_eq!(
            store.read_draft_attachment(&metas_same[0].local_path).unwrap(),
            b"PK\x03\x04sheet"
        );

        // 改名/改内容：旧文件清理、写新文件
        let atts2 = vec![DraftAttachmentInput {
            filename: "预算表-终版.xlsx".into(),
            content_type: "application/vnd.ms-excel".into(),
            data: b"NEWDATA".to_vec(),
        }];
        store
            .save_draft_with_attachments(&DraftRow { id, ..draft.clone() }, &atts2)
            .unwrap();
        let metas2 = store.draft_attachments(id).unwrap();
        assert_eq!(metas2.len(), 1);
        assert_eq!(metas2[0].filename, "预算表-终版.xlsx");
        assert_eq!(store.read_draft_attachment(&metas2[0].local_path).unwrap(), b"NEWDATA");
        assert!(!path0.exists(), "被替换的旧附件文件应清理");
        assert!(!path1.exists(), "被移除的附件文件应清理");
        let kept_path = store.root().join(&metas2[0].local_path);
        assert!(kept_path.exists());

        // 同名文件内容变化：原地覆盖
        let atts3 = vec![DraftAttachmentInput {
            filename: "预算表-终版.xlsx".into(),
            content_type: "application/vnd.ms-excel".into(),
            data: b"V2-CONTENT".to_vec(),
        }];
        store
            .save_draft_with_attachments(&DraftRow { id, ..draft.clone() }, &atts3)
            .unwrap();
        let metas3 = store.draft_attachments(id).unwrap();
        assert_eq!(store.read_draft_attachment(&metas3[0].local_path).unwrap(), b"V2-CONTENT");
        assert_eq!(metas3[0].size, 10);

        // 删除草稿：文件与元数据行都清理
        store.delete_draft(id).unwrap();
        assert!(store.draft(id).unwrap().is_none());
        assert!(store.draft_attachments(id).unwrap().is_empty());
        assert!(!kept_path.exists(), "删除草稿应删除附件文件");

        // 账号删除：草稿附件目录一并清理
        let d2 = store
            .save_draft_with_attachments(
                &DraftRow {
                    account_id: acc,
                    kind: "new".into(),
                    subject: "账号删除测试".into(),
                    ..Default::default()
                },
                &[DraftAttachmentInput {
                    filename: "a.bin".into(),
                    content_type: "application/octet-stream".into(),
                    data: vec![1, 2, 3, 4],
                }],
            )
            .unwrap();
        let m2 = store.draft_attachments(d2).unwrap();
        let p2 = store.root().join(&m2[0].local_path);
        assert!(p2.exists());
        store.delete_account(acc).unwrap();
        assert!(store.draft(d2).unwrap().is_none());
        assert!(store.draft_attachments(d2).unwrap().is_empty());
        assert!(!p2.exists());
        let _ = std::fs::remove_dir_all(store.root());
    }

    #[test]
    fn legacy_base64_draft_attachments_migrate_to_files_on_open() {
        use base64::Engine as _;
        let root = std::env::temp_dir().join(format!(
            "mail-desktop-draft-migrate-{}-{}",
            std::process::id(),
            now_nanos()
        ));
        let (acc, did) = {
            let store = Store::open(&root).unwrap();
            let acc = store
                .insert_account(&sample_account("alice@example.com"))
                .unwrap();
            // 模拟旧版：附件 base64 直接存在 draft.attachments_json
            let legacy = format!(
                r#"[{{"filename":"旧附件.txt","contentType":"text/plain","base64":"{}"}}]"#,
                base64::engine::general_purpose::STANDARD.encode(b"legacy-bytes")
            );
            store
                .conn
                .execute(
                    "INSERT INTO draft (account_id, kind, to_json, cc_json, bcc_json, subject, body, attachments_json, updated_at)
                     VALUES (?1, 'new', '[]', '[]', '[]', '旧草稿', '正文', ?2, 1)",
                    params![acc, legacy],
                )
                .unwrap();
            let did = store.conn.last_insert_rowid();
            (acc, did)
        };
        let reopened = Store::open(&root).unwrap();
        let metas = reopened.draft_attachments(did).unwrap();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].filename, "旧附件.txt");
        assert_eq!(metas[0].content_type, "text/plain");
        assert_eq!(metas[0].size, 12);
        assert!(
            metas[0]
                .local_path
                .starts_with(&format!("draft-attachments/{acc}/{did}/"))
        );
        assert_eq!(
            reopened.read_draft_attachment(&metas[0].local_path).unwrap(),
            b"legacy-bytes"
        );
        let json: String = reopened
            .conn
            .query_row(
                "SELECT attachments_json FROM draft WHERE id = ?1",
                params![did],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(json, "[]", "迁移后数据库不再保留 base64");
        let row = reopened.draft(did).unwrap().unwrap();
        assert_eq!(row.subject, "旧草稿");
        assert_eq!(row.body, "正文");
        drop(reopened);

        // 再次打开幂等：不会重复生成附件行/文件
        let reopened2 = Store::open(&root).unwrap();
        let metas2 = reopened2.draft_attachments(did).unwrap();
        assert_eq!(metas2.len(), 1);
        assert_eq!(metas2[0].local_path, metas[0].local_path);
        assert_eq!(
            reopened2.read_draft_attachment(&metas2[0].local_path).unwrap(),
            b"legacy-bytes"
        );
        drop(reopened2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn traditional_message_level_operations_and_folder_list() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        let m1 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("t1@x", "First", 100)])
            .unwrap()[0];
        let m2 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("t2@x", "Second", 300)])
            .unwrap()[0];
        let m3 = store
            .upsert_messages(acc, FOLDER_SENT, &[sample_msg("t3@x", "Sent one", 200)])
            .unwrap()[0];

        let inbox = store.folder_messages(acc, FOLDER_INBOX).unwrap();
        assert_eq!(inbox.iter().map(|m| m.id).collect::<Vec<_>>(), vec![m2, m1]);
        assert_eq!(store.folder_messages(acc, FOLDER_SENT).unwrap()[0].id, m3);

        assert!(store.toggle_message_star(m1).unwrap());
        assert!(!store.toggle_message_star(m1).unwrap());
        assert!(store.toggle_message_star(m1).unwrap());
        assert!(store.message(m1).unwrap().unwrap().is_starred);

        store.set_message_read(m2, true).unwrap();
        assert!(store.message(m2).unwrap().unwrap().is_read);
        store.set_message_read(m2, false).unwrap();
        assert!(!store.message(m2).unwrap().unwrap().is_read);

        store.trash_message(m2).unwrap();
        let inbox = store.folder_messages(acc, FOLDER_INBOX).unwrap();
        assert_eq!(inbox.iter().map(|m| m.id).collect::<Vec<_>>(), vec![m1]);
        let trash = store.folder_messages(acc, FOLDER_TRASH).unwrap();
        assert_eq!(trash.iter().map(|m| m.id).collect::<Vec<_>>(), vec![m2]);
        assert!(store.trash_message(999_999).is_err());
        assert!(store.toggle_message_star(999_999).is_err());
    }

    #[test]
    fn search_ten_thousand_messages_under_one_second() {
        use std::time::{Duration, Instant};
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        let mut msgs = Vec::with_capacity(10_000);
        for i in 0..10_000i64 {
            let mut m = sample_msg(
                &format!("bench-{i}@example.com"),
                &format!("季度报告 第{i}期"),
                1_700_000_000 + i,
            );
            m.from = vec![mime_core::EmailAddress {
                name: Some(format!("Sender {i}")),
                address: format!("sender{i}@example.com"),
            }];
            m.to = vec![addr("alice@example.com")];
            m.body_text = Some(if i % 1000 == 0 {
                format!("本周要闻：unicorn 项目进展与预算说明，编号 {i}。")
            } else {
                format!("常规周报内容，第 {i} 期，包含市场动态与产品更新。")
            });
            msgs.push(m);
        }
        store.upsert_messages(acc, FOLDER_INBOX, &msgs).unwrap();
        assert_eq!(store.counts(acc).unwrap().0, 10_000);

        // 长查询（FTS5 MATCH）
        let t0 = Instant::now();
        let hits = store.search(acc, "unicorn", 50).unwrap();
        let d_fts = t0.elapsed();
        assert_eq!(hits.len(), 10);
        assert!(hits.iter().all(|h| h.snippet.contains("unicorn")));

        // 短查询（1–2 字符，LIKE 兜底）
        let t1 = Instant::now();
        let hits2 = store.search(acc, "预算", 50).unwrap();
        let d_short = t1.elapsed();
        assert_eq!(hits2.len(), 10);

        // 主题搜索（中文 4 字，FTS）
        let t2 = Instant::now();
        let hits3 = store.search(acc, "季度报告", 50).unwrap();
        let d_subject = t2.elapsed();
        assert_eq!(hits3.len(), 50, "limit 生效");

        println!(
            "10k search: fts={:?} short-fallback={:?} subject={:?}",
            d_fts, d_short, d_subject
        );
        assert!(d_fts < Duration::from_secs(1), "FTS 搜索超过 1s: {:?}", d_fts);
        assert!(
            d_short < Duration::from_secs(1),
            "短查询兜底超过 1s: {:?}",
            d_short
        );
        assert!(d_subject < Duration::from_secs(1), "主题搜索超过 1s: {:?}", d_subject);
    }


    #[test]
    fn server_seen_flag_applies_to_new_inbox_messages_only() {
        use std::collections::HashMap;
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        let m_read = sample_msg("seen-1@x", "Already read on server", 100);
        let m_unread = sample_msg("seen-2@x", "Unread on server", 200);
        let mut seen = HashMap::new();
        seen.insert("seen-1@x".to_string(), true);
        seen.insert("seen-2@x".to_string(), false);
        let ids = store
            .upsert_messages_with_seen(
                acc,
                FOLDER_INBOX,
                &[m_read.clone(), m_unread.clone()],
                &seen,
            )
            .unwrap();
        assert!(store.message(ids[0]).unwrap().unwrap().is_read);
        assert!(!store.message(ids[1]).unwrap().unwrap().is_read);

        // 已有消息保留本地状态：本地标为未读后再同步已读标志不会覆盖
        store.set_message_read(ids[0], false).unwrap();
        let mut seen2 = HashMap::new();
        seen2.insert("seen-1@x".to_string(), true);
        seen2.insert("seen-2@x".to_string(), true);
        store
            .upsert_messages_with_seen(acc, FOLDER_INBOX, &[m_read, m_unread], &seen2)
            .unwrap();
        assert!(!store.message(ids[0]).unwrap().unwrap().is_read);
        assert!(!store.message(ids[1]).unwrap().unwrap().is_read);

        // 非收件箱（Sent）默认已读，不受 seen 影响
        let m_sent = sample_msg("seen-3@x", "Sent item", 300);
        let ids2 = store
            .upsert_messages_with_seen(acc, FOLDER_SENT, &[m_sent], &seen)
            .unwrap();
        assert!(store.message(ids2[0]).unwrap().unwrap().is_read);
    }


    #[test]
    fn star_state_is_unified_between_thread_and_messages() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();
        let m1 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("st1@x", "Thread star", 100)])
            .unwrap()[0];
        let m2 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("st2@x", "Thread star", 200)])
            .unwrap()[0];
        store
            .sync_threads(
                acc,
                &[ThreadSync {
                    key: "mid:st1@x".into(),
                    subject: "Thread star".into(),
                    participants: vec!["bob@example.com".into()],
                    earliest: Some(100),
                    latest: Some(200),
                    message_ids: vec![m1, m2],
                }],
            )
            .unwrap();
        let tid = store.threads(acc).unwrap()[0].id;
        assert!(!store.thread(tid).unwrap().unwrap().starred);

        // 对话级星标 → 消息全部星标
        assert!(store.toggle_thread_star(tid).unwrap());
        assert!(store.message(m1).unwrap().unwrap().is_starred);
        assert!(store.message(m2).unwrap().unwrap().is_starred);
        // 取消对话星标 → 消息全部取消
        assert!(!store.toggle_thread_star(tid).unwrap());
        assert!(!store.message(m1).unwrap().unwrap().is_starred);
        assert!(!store.message(m2).unwrap().unwrap().is_starred);

        // 单封星标 → 线程星标自动点亮；再取消仍有一封星标时线程保持星标
        assert!(store.toggle_message_star(m1).unwrap());
        assert!(store.thread(tid).unwrap().unwrap().starred);
        assert!(store.toggle_message_star(m2).unwrap());
        assert!(store.thread(tid).unwrap().unwrap().starred);
        assert!(!store.toggle_message_star(m1).unwrap());
        assert!(store.thread(tid).unwrap().unwrap().starred, "m2 仍星标");
        assert!(!store.toggle_message_star(m2).unwrap());
        assert!(!store.thread(tid).unwrap().unwrap().starred, "全部取消后线程取消");
    }

    // -----------------------------------------------------------------------
    // 增量同步：UID / 水位 / 清理
    // -----------------------------------------------------------------------

    #[test]
    fn fetched_upsert_persists_uid_seen_and_folder_sync_state() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();

        let m1 = sample_msg("sync-1@x", "Server read", 100);
        let m2 = sample_msg("sync-2@x", "Server unread", 200);
        let items = vec![
            FetchedMessage {
                msg: m1.clone(),
                uid: Some(10),
                seen: Some(true),
            },
            FetchedMessage {
                msg: m2.clone(),
                uid: Some(11),
                seen: Some(false),
            },
        ];
        let rep = store.upsert_fetched(acc, FOLDER_INBOX, &items).unwrap();
        assert_eq!((rep.inserted, rep.updated), (2, 0));
        assert_eq!(rep.ids.len(), 2);
        let id1 = rep.ids[0];
        let id2 = rep.ids[1];

        let s1 = store.message(id1).unwrap().unwrap();
        let s2 = store.message(id2).unwrap().unwrap();
        assert_eq!(s1.uid, Some(10));
        assert!(s1.is_read, "新收件箱消息按服务器 \\Seen 置已读");
        assert_eq!(s2.uid, Some(11));
        assert!(!s2.is_read);
        assert_eq!(
            store.folder_message_uids(acc, FOLDER_INBOX).unwrap(),
            vec![(id1, 10), (id2, 11)]
        );
        // 其他文件夹没有记录
        assert!(store.folder_message_uids(acc, FOLDER_SENT).unwrap().is_empty());

        // 已有消息再次同步：保留本地已读/文件夹，只更新内容并补齐 uid
        store.set_message_read(id2, true).unwrap();
        let mut m2b = m2.clone();
        m2b.subject = Some("Server unread (edited)".into());
        let rep2 = store
            .upsert_fetched(
                acc,
                FOLDER_INBOX,
                &[FetchedMessage {
                    msg: m2b,
                    uid: Some(11),
                    seen: Some(false),
                }],
            )
            .unwrap();
        assert_eq!((rep2.inserted, rep2.updated), (0, 1));
        let s2b = store.message(id2).unwrap().unwrap();
        assert!(s2b.is_read, "已有消息不被服务器 \\Seen 覆盖本地已读");
        assert_eq!(s2b.uid, Some(11));
        assert_eq!(s2b.msg.subject.as_deref(), Some("Server unread (edited)"));

        // 旧消息（无 uid）在后续带 uid 的同步中补齐 uid
        let legacy_id = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("legacy@x", "Legacy", 50)])
            .unwrap()[0];
        assert_eq!(store.message(legacy_id).unwrap().unwrap().uid, None);
        let rep3 = store
            .upsert_fetched(
                acc,
                FOLDER_INBOX,
                &[FetchedMessage {
                    msg: sample_msg("legacy@x", "Legacy", 50),
                    uid: Some(9),
                    seen: None,
                }],
            )
            .unwrap();
        assert_eq!((rep3.inserted, rep3.updated), (0, 1));
        assert_eq!(store.message(legacy_id).unwrap().unwrap().uid, Some(9));

        // 水位读写
        assert_eq!(store.folder_sync(acc, FOLDER_INBOX).unwrap(), None);
        let state = FolderSyncState {
            uid_validity: Some(4_200_000_001),
            last_uid: 11,
            uid_next: Some(12),
            last_sync_at: 1_797_000_000,
        };
        store.set_folder_sync(acc, FOLDER_INBOX, &state).unwrap();
        assert_eq!(store.folder_sync(acc, FOLDER_INBOX).unwrap(), Some(state.clone()));
        assert_eq!(store.folder_sync(acc, FOLDER_SENT).unwrap(), None);
        // 覆盖更新
        let state2 = FolderSyncState {
            last_uid: 15,
            ..state
        };
        store.set_folder_sync(acc, FOLDER_INBOX, &state2).unwrap();
        assert_eq!(store.folder_sync(acc, FOLDER_INBOX).unwrap(), Some(state2));

        // 账号删除级联清理水位
        store.delete_account(acc).unwrap();
        assert!(store.folder_sync(acc, FOLDER_INBOX).unwrap().is_none());
    }

    #[test]
    fn delete_messages_and_clear_folder_cleanup_fts_files_and_state() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&sample_account("alice@example.com"))
            .unwrap();

        let mut inbox = sample_msg("del-1@x", "Quarterly unicorn report", 100);
        inbox.attachments.push(mime_core::Attachment {
            filename: Some("budget.pdf".into()),
            content_type: "application/pdf".into(),
            size: 4,
            content_id: None,
            is_inline: false,
            data: b"PDF!".to_vec(),
        });
        let inbox_id = store.upsert_messages(acc, FOLDER_INBOX, &[inbox]).unwrap()[0];
        let sent_id = store
            .upsert_messages(
                acc,
                FOLDER_SENT,
                &[sample_msg("del-2@x", "Sent unicorn note", 200)],
            )
            .unwrap()[0];

        let rel = store.message(inbox_id).unwrap().unwrap().attachments[0]
            .local_path
            .clone()
            .expect("附件应落盘");
        let file = store.root().join(&rel);
        assert!(file.exists());
        store
            .set_folder_sync(
                acc,
                FOLDER_INBOX,
                &FolderSyncState {
                    uid_validity: Some(1),
                    last_uid: 5,
                    uid_next: Some(6),
                    last_sync_at: 1,
                },
            )
            .unwrap();
        assert_eq!(store.search(acc, "unicorn", 10).unwrap().len(), 2);

        // UIDVALIDITY 重置：清空 INBOX（含 FTS、附件文件、水位），不影响 Sent
        let cleared = store.clear_folder(acc, FOLDER_INBOX).unwrap();
        assert_eq!(cleared, 1);
        assert!(!file.exists(), "附件文件应一并清理");
        assert!(store.message(inbox_id).unwrap().is_none());
        assert!(store.folder_sync(acc, FOLDER_INBOX).unwrap().is_none());
        assert!(store.message(sent_id).unwrap().is_some(), "其他文件夹不受影响");
        let hits = store.search(acc, "unicorn", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, sent_id);

        // 远端删除：删指定消息，FTS 同步清理
        assert_eq!(store.delete_messages(&[sent_id]).unwrap(), 1);
        assert!(store.message(sent_id).unwrap().is_none());
        assert!(store.search(acc, "unicorn", 10).unwrap().is_empty());
        assert_eq!(store.counts(acc).unwrap().0, 0);
        // 空列表/重复删除安全
        assert_eq!(store.delete_messages(&[]).unwrap(), 0);
        assert_eq!(store.delete_messages(&[sent_id]).unwrap(), 0);
    }

    #[test]
    fn translation_cache_roundtrip_and_cleanup() {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_account("alice@example.com")).unwrap();
        let msg1 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("tr-1@x", "Hello", 10)])
            .unwrap()[0];
        let msg2 = store
            .upsert_messages(acc, FOLDER_INBOX, &[sample_msg("tr-2@x", "Bye", 20)])
            .unwrap()[0];

        assert!(store.get_translation(msg1, "zh", "m1", "h1").unwrap().is_none());
        store.save_translation(msg1, "zh", "m1", "h1", "你好").unwrap();
        assert_eq!(
            store.get_translation(msg1, "zh", "m1", "h1").unwrap().as_deref(),
            Some("你好")
        );
        // 原文/模型不同则未命中
        assert!(store.get_translation(msg1, "zh", "m1", "h2").unwrap().is_none());
        // 覆盖写
        store.save_translation(msg1, "zh", "m1", "h2", "您好").unwrap();
        assert_eq!(
            store.get_translation(msg1, "zh", "m1", "h2").unwrap().as_deref(),
            Some("您好")
        );
        // 清除全部
        assert_eq!(store.clear_translations().unwrap(), 1);
        assert!(store.get_translation(msg1, "zh", "m1", "h2").unwrap().is_none());

        // 删除消息时清理缓存
        store.save_translation(msg1, "zh", "m1", "h1", "你好").unwrap();
        store.save_translation(msg2, "zh", "m1", "h2", "再见").unwrap();
        store.delete_messages(&[msg1]).unwrap();
        assert!(store.get_translation(msg1, "zh", "m1", "h1").unwrap().is_none());
        assert_eq!(
            store.get_translation(msg2, "zh", "m1", "h2").unwrap().as_deref(),
            Some("再见")
        );

        // 删除账号时清理缓存
        store.delete_account(acc).unwrap();
        assert!(store.get_translation(msg2, "zh", "m1", "h2").unwrap().is_none());
    }

    #[test]
    fn search_filtered_supports_structured_queries() {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_account("alice@example.com")).unwrap();
        let mut m1 = sample_msg("af-1@x", "Quarterly Invoice", 100);
        m1.from = vec![mime_core::EmailAddress { name: Some("Bob".into()), address: "bob@vendor.test".into() }];
        let mut m2 = sample_msg("af-2@x", "Lunch plans", 200);
        m2.from = vec![mime_core::EmailAddress { name: Some("Carol".into()), address: "carol@example.com".into() }];
        m2.body_text = Some("Let us meet at noon".into());
        let ids = store
            .upsert_messages(acc, FOLDER_INBOX, &[m1, m2])
            .unwrap();
        store.set_message_read(ids[1], true).unwrap();
        store.toggle_message_star(ids[0]).unwrap();

        let hits = store
            .search_filtered(acc, &SearchFilter { text: "Invoice".into(), ..Default::default() }, 20)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[0]);

        let hits = store
            .search_filtered(acc, &SearchFilter { from: Some("bob@vendor".into()), ..Default::default() }, 20)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[0]);

        let hits = store
            .search_filtered(acc, &SearchFilter { unread: Some(true), ..Default::default() }, 20)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[0]);

        let hits = store
            .search_filtered(acc, &SearchFilter { starred: Some(true), ..Default::default() }, 20)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[0]);

        assert!(store
            .search_filtered(acc, &SearchFilter { has_attachment: true, ..Default::default() }, 20)
            .unwrap()
            .is_empty());

        let hits = store
            .search_filtered(acc, &SearchFilter { after: Some(150), before: Some(300), ..Default::default() }, 20)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[1]);

        let hits = store
            .search_filtered(acc, &SearchFilter { subject: Some("lunch".into()), ..Default::default() }, 20)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, ids[1]);

        // 组合条件：文本 + 未读
        assert!(store
            .search_filtered(acc, &SearchFilter { text: "Quarterly".into(), unread: Some(false), ..Default::default() }, 20)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn account_signature_outbox_and_flag_helpers_work() {
        let store = Store::open_in_memory().unwrap();
        let mut acc = sample_account("alice@example.com");
        acc.signature = "Alice\nSales".into();
        let id = store.insert_account(&acc).unwrap();
        let row = store.account(id).unwrap().unwrap();
        assert_eq!(row.signature, "Alice\nSales");

        // 更新账号资料（签名/服务器）
        let mut upd = row.clone();
        upd.signature = "New Sig".into();
        upd.email = "alice2@example.com".into();
        upd.imap_host = "imap.example.org".into();
        upd.imap_port = 993;
        upd.display_name = "Alice Two".into();
        store.update_account_profile(&upd).unwrap();
        let got = store.account(id).unwrap().unwrap();
        assert_eq!(got.email, "alice2@example.com");
        assert_eq!(got.signature, "New Sig");
        assert_eq!(got.imap_host, "imap.example.org");
        assert_eq!(got.display_name, "Alice Two");

        let m1 = store
            .upsert_messages(id, FOLDER_INBOX, &[sample_msg("ob-1@x", "One", 10)])
            .unwrap()[0];
        let m2 = store
            .upsert_messages(id, FOLDER_INBOX, &[sample_msg("ob-2@x", "Two", 20)])
            .unwrap()[0];

        // 入队与合并（同一消息同一操作只保留最新值）
        store.enqueue_outbox(id, m1, "seen", "1").unwrap();
        store.enqueue_outbox(id, m1, "seen", "0").unwrap();
        store.enqueue_outbox(id, m1, "starred", "1").unwrap();
        store.enqueue_outbox(id, m2, "archive", "").unwrap();
        let items = store.outbox_items(id).unwrap();
        assert_eq!(items.len(), 3);
        let seen = items.iter().find(|i| i.message_id == m1 && i.op == "seen").unwrap();
        assert_eq!(seen.value, "0");
        assert_eq!(seen.folder, FOLDER_INBOX);
        assert_eq!(items.iter().find(|i| i.op == "starred").unwrap().value, "1");

        let pending = store.outbox_pending(id).unwrap();
        assert!(pending.contains(&(m1, "seen".to_string())));
        assert!(pending.contains(&(m2, "archive".to_string())));

        store.outbox_fail(seen.id, "temporary").unwrap();
        let items = store.outbox_items(id).unwrap();
        let seen = items.iter().find(|i| i.message_id == m1 && i.op == "seen").unwrap();
        assert_eq!(seen.attempts, 1);
        assert_eq!(seen.last_error.as_deref(), Some("temporary"));
        store.outbox_done(seen.id).unwrap();
        assert_eq!(store.outbox_items(id).unwrap().len(), 2);

        // 删除消息时 outbox 行随外键级联清理
        store.delete_messages(&[m2]).unwrap();
        let items = store.outbox_items(id).unwrap();
        assert!(items.iter().all(|i| i.message_id != m2));
        assert_eq!(items.len(), 1);

        // 会话最旧时间戳（加载更早边界）
        assert_eq!(store.folder_oldest_timestamp(id, FOLDER_INBOX).unwrap(), Some(10));

        // 账号删除级联清理 outbox
        store.delete_account(id).unwrap();
        assert!(store.outbox_items(id).unwrap().is_empty());
    }

    #[test]
    fn update_message_flags_updates_thread_star_aggregate() {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_account("alice@example.com")).unwrap();
        let ids = store
            .upsert_messages(
                acc,
                FOLDER_INBOX,
                &[sample_msg("fl-1@x", "Flag", 10), sample_msg("fl-2@x", "Flag 2", 20)],
            )
            .unwrap();
        // 先建线程
        let msgs = store.messages(acc).unwrap();
        let key = "k-flag".to_string();
        store
            .sync_threads(
                acc,
                &[ThreadSync {
                    key,
                    subject: "Flag".into(),
                    participants: vec!["bob@example.com".into()],
                    earliest: Some(10),
                    latest: Some(20),
                    message_ids: msgs.iter().map(|m| m.id).collect(),
                }],
            )
            .unwrap();
        let tid = store.thread_of_message(ids[0]).unwrap().unwrap();
        store.update_message_flags(ids[0], Some(true), Some(true)).unwrap();
        let m = store.message(ids[0]).unwrap().unwrap();
        assert!(m.is_read && m.is_starred);
        assert!(store.thread(tid).unwrap().unwrap().starred);
        // 取消全部星标后线程星标聚合为 false
        store.update_message_flags(ids[0], None, Some(false)).unwrap();
        assert!(!store.message(ids[0]).unwrap().unwrap().is_starred);
        assert!(!store.thread(tid).unwrap().unwrap().starred);
    }

    #[test]
    fn backup_to_writes_consistent_snapshot_and_attachments() {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_account("alice@example.com")).unwrap();
        let msg = sample_msg("bk-1@x", "Backup me", 100);
        store.upsert_messages(acc, FOLDER_INBOX, &[msg]).unwrap();
        let dest = std::env::temp_dir().join(format!(
            "mail-desktop-backup-{}-{}",
            std::process::id(),
            now_nanos()
        ));
        std::fs::create_dir_all(&dest).unwrap();
        let folder = store.backup_to(&dest).unwrap();
        assert!(folder.join("mail.db").exists());
        assert!(folder.join("attachments").exists(), "附件目录应被复制");
        drop(store);
        // 备份库可用 Store::open 打开并读到原账号与消息
        let restored = Store::open(&folder).unwrap();
        let accs = restored.accounts().unwrap();
        assert_eq!(accs.len(), 1);
        assert_eq!(accs[0].email, "alice@example.com");
        let (mc, _tc) = restored.counts(accs[0].id).unwrap();
        assert_eq!(mc, 1);
        assert!(folder.join("mail.db").metadata().unwrap().len() > 0);
        let _ = std::fs::remove_dir_all(&dest);
    }
}

