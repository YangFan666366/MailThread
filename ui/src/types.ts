export interface AccountInfo {
  id: number;
  email: string;
  displayName: string;
  provider: string;
  imapHost: string;
  imapPort: number;
  smtpHost: string;
  smtpPort: number;
  tls: boolean;
  smtpTls: boolean;
  smtpPlain: boolean;
  authKind: string;
  demo: boolean;
  active: boolean;
  hasSecret: boolean;
  messageCount: number;
  threadCount: number;
  /** 账号级签名；为空时回退到全局设置中的签名 */
  signature: string;
}

export interface UpdateAccountInput {
  id: number;
  email: string;
  displayName: string;
  signature: string;
  imapHost: string;
  imapPort: number;
  tls: boolean;
  smtpHost: string;
  smtpPort: number;
  smtpTls: boolean;
  smtpPlain: boolean;
  /** 留空表示不修改密码/授权码 */
  password?: string | null;
}

export interface ProviderInfo {
  provider: string;
  imapHost: string;
  imapPort: number;
  smtpHost: string;
  smtpPort: number;
  tls: boolean;
  oauthSupported: boolean;
  oauthAuthEndpoint: string;
  oauthTokenEndpoint: string;
  oauthScopes: string;
  oauthExtraParams: string;
}

export interface ThreadSummary {
  id: number;
  subject: string;
  participants: string[];
  latest: number | null;
  earliest: number | null;
  messageCount: number;
  /** 最新一封邮件的发件人显示名（无显示名时为地址） */
  latestFrom: string;
  /** 最新一封邮件的发件人地址 */
  latestFromAddress: string;
  /** 最新一封是否由当前账号自己发出 */
  latestFromIsMe: boolean;
  snippet: string;
  unreadCount: number;
  starred: boolean;
}

export interface AttachmentView {
  index: number;
  filename: string | null;
  contentType: string;
  size: number;
  isInline: boolean;
  contentId: string | null;
}

export interface MessageView {
  /** 消息 rowid（回复/转发/取附件时回传） */
  index: number;
  messageId: string | null;
  subject: string | null;
  fromName: string | null;
  fromAddress: string;
  to: string[];
  cc: string[];
  date: string | null;
  dateTimestamp: number | null;
  folder: string;
  bodyNew: string;
  bodyQuoted: string;
  hasQuoted: boolean;
  bodyTextRaw: string;
  htmlBlocked: string | null;
  htmlRemote: string | null;
  attachments: AttachmentView[];
  isMe: boolean;
}

export interface ThreadDetail {
  id: number;
  subject: string;
  participants: string[];
  messageCount: number;
  earliest: number | null;
  latest: number | null;
  starred: boolean;
  messages: MessageView[];
}

export interface AttachmentPayload {
  filename: string | null;
  contentType: string;
  base64: string;
}

export interface AddAccountInput {
  email: string;
  password: string;
  displayName?: string;
  imapHost?: string;
  imapPort?: number;
  tls?: boolean;
  smtpHost?: string;
  smtpPort?: number;
}

export interface ComposePrefill {
  kind: "new" | "reply" | "replyAll" | "forward" | string;
  to: string[];
  cc: string[];
  subject: string;
  quotedText: string;
  inReplyTo: string | null;
  references: string[];
  originalFrom: string;
  originalDate: string | null;
  originalBody: string;
  /** 转发时预填的原邮件附件 */
  attachments: ComposeAttachmentInput[];
}

export interface ComposeAttachmentInput {
  filename: string;
  contentType: string;
  base64: string;
}

export interface SendInput {
  accountId: number | null;
  kind: string;
  to: string[];
  cc: string[];
  bcc: string[];
  subject: string;
  body: string;
  replyTo: number | null;
  attachments: ComposeAttachmentInput[];
  draftId?: number | null;
}

export interface SendResult {
  /** 实际使用的发件账号 id（ComposeModal 里可切换发件账号） */
  accountId: number;
  savedId: number;
  threadId: number | null;
  messageId: string;
  to: string[];
  cc: string[];
  subject: string;
}

export interface OAuthStartParams {
  authEndpoint: string;
  tokenEndpoint: string;
  clientId: string;
  clientSecret: string | null;
  scopes: string;
  extraParams: string | null;
}

export interface OAuthStartResult {
  state: string;
  authUrl: string;
  redirectUri: string;
}

export interface OAuthPollResult {
  status: "pending" | "ready" | "error" | string;
  error: string | null;
}

export interface TokenSet {
  accessToken: string;
  refreshToken: string | null;
  expiresIn: number | null;
  tokenType: string | null;
  scope: string | null;
  expiresAt: number | null;
}

export interface OAuthTokensInput {
  accessToken: string;
  refreshToken: string | null;
  expiresAt: number | null;
  tokenEndpoint: string;
  clientId: string;
  clientSecret: string | null;
}

export interface AddAccountOAuthInput {
  email: string;
  displayName: string | null;
  tokens: OAuthTokensInput;
  imapHost: string | null;
  imapPort: number | null;
  tls: boolean;
}

// ---------------------------- S3 ----------------------------

export interface SearchHit {
  messageId: number;
  threadId: number | null;
  subject: string;
  from: string;
  snippet: string;
  folder: string;
  dateTimestamp: number | null;
  isRead: boolean;
  isStarred: boolean;
}

export interface MessageSummary {
  id: number;
  threadId: number | null;
  subject: string;
  fromName: string | null;
  fromAddress: string;
  to: string[];
  date: string | null;
  dateTimestamp: number | null;
  folder: string;
  snippet: string;
  isRead: boolean;
  isStarred: boolean;
  hasAttachments: boolean;
  isMe: boolean;
}

export interface MessageDetail {
  id: number;
  threadId: number | null;
  messageId: string | null;
  subject: string | null;
  fromName: string | null;
  fromAddress: string;
  fromDisplay: string;
  to: string[];
  cc: string[];
  bcc: string[];
  date: string | null;
  dateTimestamp: number | null;
  folder: string;
  isRead: boolean;
  isStarred: boolean;
  isMe: boolean;
  bodyText: string;
  htmlBlocked: string | null;
  htmlRemote: string | null;
  attachments: AttachmentView[];
  hasQuoted: boolean;
}

export interface SettingsView {
  theme: "light" | "dark" | string;
  remoteImages: "block" | "allow" | string;
  syncIntervalMin: number;
  signature: string;
  /** 允许加载远程图片的发件人白名单（完整地址 / @域名 / 域名） */
  remoteAllowSenders: string[];
  /** 是否启用本地离线翻译按钮 */
  translateEnabled: boolean;
  /** 翻译目标语言（当前仅 zh） */
  translateTargetLang: string;
  /** 深色模式下对 HTML 正文进行「夜间柔化」（手动开启，默认关闭） */
  htmlNightSoften: boolean;
  dataDir: string;
  dbPath: string;
  dbSizeBytes: number;
  logPath: string;
  version: string;
  license: string;
  githubUrl: string;
}

export interface SettingsPatch {
  theme?: "light" | "dark";
  remoteImages?: "block" | "allow";
  syncIntervalMin?: number;
  signature?: string;
  remoteAllowSenders?: string[];
  translateEnabled?: boolean;
  translateTargetLang?: "zh";
  htmlNightSoften?: boolean;
}

export interface DraftAttachment {
  filename: string;
  contentType: string;
  base64: string;
}

export interface DraftView {
  id: number;
  kind: string;
  replyTo: number | null;
  to: string[];
  cc: string[];
  bcc: string[];
  subject: string;
  body: string;
  attachments: DraftAttachment[];
  updatedAt: number;
}

export interface DraftSummary {
  id: number;
  kind: string;
  replyTo: number | null;
  to: string[];
  cc: string[];
  subject: string;
  snippet: string;
  attachmentCount: number;
  updatedAt: number;
}

export interface DraftInput {
  id?: number | null;
  kind: string;
  replyTo?: number | null;
  to: string[];
  cc: string[];
  bcc: string[];
  subject: string;
  body: string;
  attachments: ComposeAttachmentInput[];
}

export interface SyncResult {
  fetched: number;
  added: number;
  /** 远端已删除（或 UIDVALIDITY 重置清空）而本地移除的条数 */
  removed: number;
  /** 是否因 UIDVALIDITY 变化重置重建 */
  reset: boolean;
  messageCount: number;
  threadCount: number;
  message: string;
}


export interface TranslationStatus {
  modelInstalled: boolean;
  modelDir: string;
  modelSizeBytes: number;
  downloadSizeBytes: number;
  runtimeAvailable: boolean;
  runtimeVersion: string;
  runtimePath: string;
  runtimeError: string | null;
  modelId: string;
  targetLang: string;
}

export interface TranslationResult {
  messageId: number;
  targetLang: string;
  sourceLang: string;
  translatedText: string;
  skipped: boolean;
  cached: boolean;
  note: string | null;
}

export interface LoadOlderResult {
  fetched: number;
  added: number;
  hasMore: boolean;
  message: string;
}

export interface MailSyncedEvent {
  accountId: number;
  added: number;
  removed: number;
  result: SyncResult;
}

export interface BackupResult {
  path: string;
  sizeBytes: number;
  files: number;
}
