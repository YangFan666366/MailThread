# 架构说明

本文档描述 MailThread（对话式邮箱）的整体架构、核心模块与关键流程。项目采用 Rust workspace + Tauri 2 + React/TypeScript 的单体桌面应用结构，所有数据本地优先保存。

## 1. 总览

```
┌─────────────────────────────────────────────────────────────┐
│ ui/  React 18 + TypeScript + Vite（WebView2 中运行）          │
│   对话视图 · 传统视图 · 撰写弹窗 · 设置弹窗 · 全屏阅读层       │
└───────────────────────────┬─────────────────────────────────┘
                            │ Tauri IPC（invoke 命令，camelCase）
┌───────────────────────────┴─────────────────────────────────┐
│ src-tauri/  命令层（42 个命令） + 窗口/托盘/外链/日志/实时同步  │
└───┬────────┬────────┬─────────┬──────────┬─────────┬────────┘
    │        │        │         │          │         │
 mime-core threading quoting html-sanitize storage  mail-send / oauth2
 解析       归并      引用剥离 清洗/CSS/CSP  SQLite   SMTP/OAuth2
```

- 核心算法模块独立成 crate，可单独测试并附带回归语料。
- 前端只通过 Tauri 命令与后端交互；命令参数与返回结构统一 camelCase。
- 凭证仅在 Rust 侧解密使用，不返回到前端。

## 2. 核心 crate

| crate | 职责 | 测试 |
|---|---|---:|
| `mime-core` | 用 `mail-parser` 解析原始 `.eml`（完整编码支持）为统一 `Message`（发件人/收件人/Reply-To/主题/日期/正文/HTML/附件/Message-ID/In-Reply-To/References） | 5（含 20 封样本） |
| `threading` | 对话归并引擎：基于 `References`/`In-Reply-To`/Message-ID、规范化主题（Re/Fwd/回复/转发等）、参与者与时间窗口归并邮件；支持合并转发拆分 | 15（含 100 段语料） |
| `quoting` | 引用剥离：识别硬分隔条、折行引导语、Outlook 头块、签名、移动端签名与中英文免责声明，输出 `new_content` / `quoted_content` | 13（含 61 例语料） |
| `html-sanitize` | 邮件 HTML 安全清洗、CSS 声明级过滤、`<style>` 规则保守过滤、CSP 文档、HTML→纯文本 | 15 |
| `storage` | SQLite（bundled）持久化、FTS5 trigram 全文索引、账号/凭据（DPAPI）、消息/线程/文件夹、设置、草稿与附件文件存储、同步水位、outbox 回写队列、结构化搜索、备份 | 24 |
| `mail-send` | 构建回复/回复全部/转发 MIME（含原邮件引用与附件）、SMTP 发送（明文/TLS、PLAIN/LOGIN/XOAUTH2） | 13 |
| `oauth2` | OAuth2 授权码 + PKCE S256、本地回环回调、token 交换与刷新（Gmail/Outlook 可配置端点） | 5 |
| `translate` | 本地离线英译中：ONNX Runtime C API shim（运行时 LoadLibrary `onnxruntime.dll`）+ OPUS-MT 量化 ONNX（encoder/decoder/decoder_with_past）+ `tokenizers`；模型下载与 SHA-256 校验、语言检测、段落切分、译文缓存键 | 6 (+1 ignored) |
| `src-tauri` | Tauri 2 窗口/托盘、42 个命令、IMAP 增量/IDLE/回写/加载更早、外链校验、日志轮转、备份 | 25 |

合计 123 项 Rust 测试通过（另有 1 项需要本机模型/运行时的 `#[ignore]` 测试）。

## 3. 数据模型（SQLite）

数据库文件位于 `%APPDATA%\app.mailthread.desktop\mail.db`，附件/草稿附件分别保存为 `attachments/` 与 `draft-attachments/` 下的普通文件。

| 表 | 关键字段 | 说明 |
|---|---|---|
| `account` | email, display_name, provider, imap_*, smtp_*, auth_kind, oauth_*, signature | 账号配置（不含明文凭据）；账号级签名 |
| `secret` | account_id, blob | DPAPI 加密后的密码/授权码/OAuth2 令牌 |
| `message` | msg_key, folder, uid, message_id, in_reply_to_json, references_json, subject, from/to/cc/bcc_json, reply_to_json, date_timestamp, body_text, body_html, is_read, is_starred, thread_id | `UNIQUE(account_id, msg_key)`；重复同步保留本地已读/星标/文件夹状态 |
| `message_fts` | subject, body, sender, recipients | FTS5 虚拟表（`tokenize='trigram'`，rowid = message.id） |
| `attachment` | message_ref, idx, filename, content_type, size, is_inline, content_id, local_path | 附件元数据；字节存文件 |
| `thread` | account_id, subject, … | 归并后的对话 |
| `folder_sync` | account_id, folder, uid_validity, last_uid, uid_next, last_sync_at | 增量同步水位 |
| `setting` | key, value | 外观、远程图片策略与白名单、同步间隔、签名等 |
| `draft` / `draft_attachment` | … | 草稿与草稿附件元数据（附件字节存文件，`ON DELETE CASCADE`） |
| `translation_cache` | message_id, target_lang, model_id, source_hash, translated_text, created_at | 本地离线译文缓存；复合主键 `(message_id, target_lang, model_id)`；消息/账号删除时清理 |
| `outbox` | account_id, message_id, op(seen/starred/archive/trash), value, attempts, last_error | IMAP 回写队列；同消息同操作合并；消息/账号删除级联清理 |

旧版数据库打开时会自动补齐新增列/表（`ensure_migrations`）、回填 FTS 索引，并把旧草稿内嵌 base64 附件迁移为文件存储。

## 4. 关键流程

### 4.1 收信与真增量同步

1. `SELECT INBOX` 读取 `exists`、`uid_validity`、`uid_next`。
2. 首次同步（无水位）：`UID SEARCH SINCE`（120 天 → 1 年 → ALL）圈定候选，批量 `BODY.PEEK[HEADER]` 按邮件 `Date` 倒序选出最新 30 封，再用 `BODY.PEEK[]` 取全文与 `FLAGS`；水位记为 `UIDNEXT - 1`。
3. 已有水位且 `uid_validity` 未变：`UID SEARCH ALL` 获取现存 UID 集合，只拉取 `> last_uid` 的邮件（单批上限 500，剩余下次继续）；本地有 UID 但不在服务器集合中的消息视为远端已删除并从本地移除。
4. `uid_validity` 变化：清空本地该文件夹并按首次同步重建。
5. 新消息根据服务器 `\Seen` 判断已读；已有消息保留本地状态。拉取使用 `BODY.PEEK[]` 避免误标服务器已读。

### 4.2 归并与引用剥离

- 收信入库后对话内的邮件按 `References` / `In-Reply-To` 建图，结合规范化主题（去 Re/Fwd 等前缀）、参与者与时间窗分组，合并转发拆分后归并；输出 `thread` 与未读计数等。
- 每封邮件展示前由 `quoting` 生成 `new_content` 与 `quoted_content`；界面默认只显示新内容，可展开查看被剥离原文，回复/转发按标准邮件格式带上引用。

### 4.3 HTML 安全渲染

- 后端 `html_documents()` 生成两份完整 HTML 文档：`htmlBlocked`（默认阻止远程图片）与 `htmlRemote`（允许远程图片）。
- `html-sanitize` 的白名单标签输出并自动配平；`script`/`iframe`/`object`/`svg`/`form` 等及其内容丢弃；事件属性（`on*`）永不输出；`href` 仅允许 `http/https/mailto/tel` 且先解码实体与控制字符再检查。
- CSS 逐声明过滤：属性名与值做结构与黑名单校验（拒绝 `expression(`、`javascript:`、`behavior`、`-moz-binding`、`position:fixed/sticky`、转义与危险字符）；`<style>` 块只保留普通规则与一层 `@media`，丢弃 `@import`/`@font-face`/`@keyframes`；`url()` 仅允许 `data:image` 位图，远程 URL 仅在允许远程图片时保留。
- 文档内嵌 CSP：`default-src 'none'; img-src data:; style-src 'unsafe-inline'; script-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'`（允许远程图片时 `img-src` 增加 `https: http:`）。
- 前端在 `sandbox="allow-popups allow-popups-to-escape-sandbox"`（无 `allow-scripts` / `allow-same-origin`）的 `srcdoc` iframe 中渲染；主窗口 CSP 也限制图片源与脚本。
- 邮件内链接经 `is_openable_external()` 校验后由 `ShellExecuteW` 交给系统默认浏览器打开。

### 4.4 发送

- 撰写弹窗生成 `SendInput`（收件人/抄送/密送/主题/正文/附件/`draftId`），后端构建 MIME（回复按 `Reply-To` 优先、`In-Reply-To`/`References`、HTML/纯文本引用与附件），通过 `lettre` 走 SMTP。
- 发送成功后写入本地「已发送」、归并回对应对话并删除草稿；失败返回可读错误并写日志。

### 4.5 本地离线翻译（英 → 简体中文）

- **模型**：`Helsinki-NLP/opus-mt-en-zh` 的量化 ONNX 导出（Xenova 版）：`encoder_model_quantized.onnx`（约 53MB）、`decoder_model_quantized.onnx`（约 60MB，首步无 KV）、`decoder_with_past_model_quantized.onnx`（约 57MB，后续步带 KV 缓存）+ `tokenizer.json`（`normalizer` 置 null 后加载）；模型许可 Apache-2.0。
- **推理**：`crates/translate` 自带 C shim 用 `LoadLibraryExW` 加载与 exe 同目录的 `onnxruntime.dll`（1.20.1，MIT）；Rust 侧做句子分段（<=360 字符/块）、`tokenizers` 编码、encoder → decoder（首步从 `decoder_start_token_id=65000` 贪心）→ decoder_with_past 循环，保留 encoder 交叉 KV、每步替换 decoder KV，输出到 EOS(0) 或长度上限；段落已是中文/无英文时跳过。
- **安装与校验**：`install_model` 从 `MAILTHREAD_MODEL_MIRROR`（默认 `https://hf-mirror.com/Xenova/opus-mt-en-zh/resolve/main`）逐文件下载到 `.part`，校验大小与 SHA-256（tokenizer 校验原始哈希后置空 normalizer 再落盘），写 `manifest.json`；保存在 `<data>/models/opus-mt-en-zh-v1/`；`translation_status` 返回模型/运行时状态，可删除模型并释放引擎。
- **翻译流程**：`translate_message(message_id)` 读取消息的纯文本正文 → `quoting::strip_quotes` 只取新内容 → 语言检测（中文/无英文直接返回 `skipped` 提示）→ `translation_cache` 命中（message + zh + model_id + source_hash）→ 未命中则 `spawn_blocking` 本地推理并写缓存；原文/译文不写日志（只记字符数）。
- **界面**：设置 → 翻译（启用开关默认关、模型下载/删除、清除缓存、运行时状态）；对话气泡与传统视图阅读区「翻译」按钮；译文块显示在原文上方，支持「对照 / 仅译文 / 仅原文」；HTML 邮件保留原图文 iframe，译文以文本块显示（不破坏版式）。
- **验证**：`crates/translate` 单测（含真实模型 ignored 测试）；storage `translation_cache_roundtrip_and_cleanup`；main 设置测试；E2E（mock IMAP + 本地 HTTP 模型镜像 + debug/release 应用 + CDP）验证模型下载校验、开关保存、气泡翻译耗时 ~3s、模式切换、缓存命中（传统视图 `0.3s` 标「缓存」）、中文邮件跳过提示。

## 5. 前端结构（`ui/src`）

- `App.tsx`：状态机（账号、文件夹、对话/消息列表、选中项、搜索、设置、草稿）与自动同步定时器、主题切换、视图切换。
- `ConversationView.tsx`：时间线气泡、引用/图文切换、远程图片控制、全屏阅读层（`createPortal` 到 `body`，`Esc`/遮罩/关闭按钮退出）。
- `TraditionalView.tsx`：列表 + 阅读区，沙箱 iframe 渲染。
- `ComposeModal.tsx`：新写/回复/全部回复/转发、草稿自动保存与手动保存、附件、发送状态。
- `SettingsModal.tsx`：外观、远程图片策略与发件人白名单、自动同步间隔、签名、账号管理（删除二次确认）、存储位置、关于。
- `AttachmentCard.tsx`：附件卡片与「另存为」。
- `useTranslation.ts` / `TranslationPanel.tsx`：单条消息翻译状态（加载/错误/提示/模式）与译文块（对照/仅译文/仅原文）。

## 6. 打包与发布

- Windows x64 release 可执行文件 + `WebView2Loader.dll` + `onnxruntime.dll`（约 13.6MB，翻译运行时）组成便携包；`tools/fetch-ort-runtime.py` 可从 PyPI 获取并校验 onnxruntime.dll。
- `packaging/installer.nsi`（NSIS 3.x，Unicode）：按用户安装到 `%LOCALAPPDATA%\Programs\MailThread`，检查 WebView2 Runtime，创建快捷方式与卸载项，卸载保留用户数据。
- 发布产物：NSIS 安装包、便携 zip，以及面向测试者的使用指南 PDF。

## 7. 已知边界

- 双向回写只覆盖收件箱：归档/删除要求服务器存在 `\Archive` / `\Trash` 特殊文件夹（或常见同名文件夹），缺失时该 outbox 项记录失败并留待重试；已归档/垃圾箱邮件暂不继续回写标志，也不支持撤销/还原。
- 只同步收件箱（增量 + 每次 30 封的「加载更早」）；Sent/Trash/Archive/自定义文件夹不从服务器同步。
- 实时同步依赖 IMAP IDLE（45 秒超时用于检查账号切换/断线重连）；无 IDLE 的服务器退化为 60 秒轮询。新邮件提示为应用内 toast，无系统级通知；关闭窗口直接退出（托盘随进程）。
- 账号编辑不改变认证方式；OAuth2 过期仍需删除重加授权。
- `cid:` 仅解析位图（png/jpeg/gif/webp/bmp，≤10MB），SVG 与缺失 Content-ID 仍显示占位；`data:image/svg+xml` 明确拒绝；CSS 变量/动画/外链字体不保留。
- 自研清洗器不是完整 HTML5 解析器，建议第三方审计与 fuzz。
- 界面仅简体中文；暂无自动更新、代码签名与 macOS/Linux 构建。

---

## 8. v0.3.0：实时同步、双向回写与日常体验

### 8.1 实时收信（IMAP IDLE）与托盘

- `start_realtime_watcher` 在 `setup` 中启动后台线程 `realtime_watcher_loop`：每 5 秒读取当前激活账号；账号切换、账号配置指纹变化（`account_fingerprint`，每 45 秒检查一次）或断线（30 秒退避后重试）时重建连接。
- `watch_connect` + `realtime_idle_loop`：`SELECT INBOX` → 检查 `CAPABILITY` 是否含 `IDLE`；有则循环 `session.idle()` + `wait_with_timeout(45s)`（超时用于检查账号切换并重新进入 IDLE），`MailboxChanged` 时调用 `perform_sync_blocking`；无 IDLE 时关闭连接改为每 60 秒轮询同步。
- `perform_sync_blocking` 是手动同步、IDLE、托盘「立即同步」共用的阻塞入口：先回写 outbox，再执行原有基线/增量网络同步，落库后若新增/删除/重置则 `app.emit("mail-synced", MailSyncedEvent)`；前端 `listen("mail-synced")` 刷新列表、更新账号统计并弹 toast。
- 托盘（`TrayIconBuilder`，`tray-icon` feature；图标使用预解码 32×32 RGBA `icons/tray-32.rgba`，避免引入 `image-png` 依赖）：菜单「打开主窗口 / 立即同步 / 退出」，左键单击恢复并聚焦主窗口。

### 8.2 双向状态同步（outbox）

- 表 `outbox(id, account_id, message_id, op, value, created_at, attempts, last_error, UNIQUE(message_id, op))`，`op ∈ {seen, starred, archive, trash}`。
- 本地操作（`get_thread` / `get_message` / `toggle_*` / `set_*` / `archive_thread` / `trash_*`）修改 SQLite 后调用 `enqueue_thread_op` / `enqueue_message_op`（仅 `folder = INBOX AND uid IS NOT NULL`），随后 `kick_outbox_flush` 在后台线程回写；`get_thread` 打开即已读、`archive/trash` 在改 folder **之前**入队移动操作（回写逻辑对 archive/trash 不按当前 folder 跳过）。
- `flush_outbox_imap`：打开连接 → `SELECT INBOX` → `CAPABILITY`（判断 `MOVE`/`UIDPLUS`）→ `LIST "*"` 识别特殊文件夹（special-use 属性和常见名称：Trash/Archive/已删除/垃圾箱/归档/All Mail 等）；`seen`/`starred` 用 `UID STORE ±FLAGS.SILENT (\Seen|\Flagged)`；`archive`/`trash` 优先 `UID MOVE`，否则 `UID COPY + UID STORE +FLAGS.SILENT (\Deleted) + UID EXPUNGE/EXPUNGE`。逐条返回结果：成功 `outbox_done`，失败 `outbox_fail`（累加 attempts 与错误，后续同步重试）。
- 入站标志：增量同步在 `incremental_sync` 额外对本地/新 UID 执行 `UID FETCH <set> (UID FLAGS)` 得 `server_flags: HashMap<uid,(seen,flagged)>`；`apply_folder_sync` 落库后遍历本地 UID，只要没有对应的 pending outbox 操作就回填 `is_read` / `is_starred`（并维护线程星标聚合）。`BODY.PEEK[]` 继续保证读取不误标服务器已读。

### 8.3 加载更早邮件

- 以收件箱最旧一封的 `date_timestamp` 为边界：`UID SEARCH BEFORE dd-Mon-yyyy` 取严格更早日期的候选，按 `Date` 倒序取最近 30；不足 30 再 `UID SEARCH ON` 同日候选并用 `BODY.PEEK[HEADER]` 过滤出时间戳更早的邮件补齐。`upsert_fetched` 入库后重建对话，不修改 `folder_sync.last_uid` 水位。返回 `{fetched, added, hasMore, message}`。

### 8.4 `cid:` 内嵌图片

- `build_cid_map`：遍历附件元数据，按 `content_id`（去尖括号/trim/小写）读取附件文件，构造 `data:image/(png|jpeg|gif|webp|bmp);base64,...`（仅位图且 ≤10MB；`image/jpg` 归一为 `image/jpeg`，SVG 等拒绝）。
- `html-sanitize::resolve_cid_sources`：仅在标签内 `src` 属性值以 `cid:` 开头时替换为映射中的 data URL（支持双引号/单引号/无引号，大小写不敏感；文本节点不改写）；之后仍走原有清洗与 CSP（`img-src data:` 允许）。缺失/被拒绝的 cid 维持可见占位。前端附件列表过滤掉已渲染的内嵌图片（`isInline && contentId && image/*`）。

### 8.5 账号编辑、账号签名与撤销发送

- `update_account` 命令：校验邮箱/主机/端口/签名长度（≤2000），`Store::update_account_profile` 更新 `email/display_name/provider/signature/imap_*/smtp_*`；`password` 非空时仅替换 secret 的 password 字段（DPAPI 重新加密），留空不改。表 `account` 新增 `signature` 列（旧库 `ALTER TABLE` 迁移）。`AccountInfo.signature` 返回前端；撰写弹窗按 `activeAccount.signature.trim() || settings.signature` 带入。
- 编写界面：`AccountEditModal`（由设置 → 账号管理「编辑」打开）。
- 撤销发送：`ComposeModal` 新增 `pendingSend` 5 秒倒计时；发送按钮先校验收件人/账号再进入倒计时，条形提示提供「撤销发送」（返回编辑、保留草稿）与「立即发送」（跳过等待）；倒计时期间表单禁用、自动保存暂停。修复：将 `if (!open) return null` 移至所有 Hook 之后，避免 React #310 Hook 顺序错误。

### 8.6 批量整理、快捷键、高级搜索、安全提示与备份

- 批量整理：对话视图（收件箱）每条对话前复选框 + 全选；选中后显示 `.bulk-bar`（已读/未读/归档/删除/取消），循环调用既有命令（每个命令各自入队 outbox）。
- 快捷键（`App.tsx` window keydown，输入框/弹窗内不触发）：`j/k` 切换并打开对话或邮件、`r` 回复当前（对话视图回复最新一封）、`s` 星标、`a` 归档、`u` 标未读、`/` 聚焦搜索。
- 高级搜索：`parse_search_query`（支持双引号短语）→ `SearchFilter`；`Store::search_filtered` 动态 SQL 组合 `from:`（发件人 JSON 子串）、`subject:`、`has:attachment`（EXISTS 附件表）、`is:unread/is:read`、`is:starred`、`before:/after:`（UTC 日期转 Unix 秒）；自由文本 ≥3 字符走 FTS5 子查询，更短走 LIKE 回退；纯自由文本仍走原 `Store::search` 以保留 bm25 排序。
- 安全提示：前端 `senderWarning()` 检查显示名中的邮箱地址与真实 From 地址是否一致，不一致时在气泡/阅读区显示 `.sender-warn`。
- 错误边界：`main.tsx` 的 `ErrorBoundary` 捕获渲染异常，显示错误信息、提示与「重新加载界面」按钮，并通过 `log_line` 写入日志。
- 数据备份：`Store::backup_to(dest)` 用 `VACUUM INTO` 生成一致性 `mail.db` 快照并递归复制 `attachments/` 与 `draft-attachments/` 到 `MailThread-backup-<ts>/`（不含 `models/` 与日志）；`backup_data` 命令经 rfd 选择目录，`open_data_dir` 用系统资源管理器打开数据目录。

### 8.7 测试与实测

- 单测：storage 24（新增 outbox/账号签名/标志聚合/结构化搜索/备份）；html-sanitize 17（`resolve_cid_sources`、文档固定脚本与 CSP 哈希）；mail-desktop 25（新增 `cid` 数据映射、outbox 写回 mock、服务器标志回填、搜索解析/执行等）；全工作区 **123** 通过（1 ignored）。
- E2E（debug 与 release）：`E:/rust-target/v03_e2e.py`（mock IMAP 多线程 + mock SMTP + CDP）验证 IDLE 实时收信与 toast、星标/已读/归档/垃圾箱回写（mock 日志出现 `STORE ... \Flagged`、`STORE ... \Seen`、`MOVE ... Archive/Trash`，outbox 清空）、账号编辑与账号签名带入、撤销发送/立即发送（smtp 收到 .eml）、批量选择、`j` 快捷键、高级搜索；`E:/rust-target/v03_e2e2.py` 验证基线 30→加载更早 36 封→无更多提示、`cid:` 内嵌图（`html_blocked` 与 iframe `srcdoc` 含 `data:image/png`）、仿冒显示名提示、搜索 UI 2 条命中、设置中编辑账号 UI 保存。
- mock IMAP 服务器（`tools/mock-imap-server.py`）改为线程化共享状态，支持 `LIST` 特殊文件夹、`UID STORE`、`UID COPY/MOVE`、`EXPUNGE`、`UID SEARCH BEFORE/ON`、`IDLE` 变更推送。


## 9. v0.4.0：界面与阅读体验改版

### 9.1 HTML 预览自适应高度（CSP 哈希放行固定脚本）

- 气泡 iframe 改为 `sandbox="allow-scripts allow-popups allow-popups-to-escape-sandbox"`（仍无 `allow-same-origin`），使文档内可运行一段**常量脚本** `html_sanitize::FRAME_SCRIPT`：① 读取 `documentElement/body.scrollHeight`，经 `ResizeObserver`、`load`（含图片）、`resize` 节流后 `parent.postMessage({source:"mailthread-frame", type:"height", height}, "*")`；② 捕获 `click`（排除链接/按钮/输入/媒体等控件、滚动条区域、修饰键、已有选中文字；260ms 防抖并在 `dblclick` 或 `mousedown.detail>1` 时取消）后发 `{type:"expand"}`；③ `keydown` 的 Escape 发 `{type:"escape"}`。脚本不读取/发送任何邮件正文或表单数据，也不发起网络请求。
- `sanitize_document` 在 `</body>` 前注入该脚本，且文档 `<meta http-equiv="Content-Security-Policy">` 的 `script-src` 只写 `'sha256-<Base64>'`（由 `frame_script_sha256()` 对脚本常量计算）；`src-tauri/tauri.conf.json` 的应用级 CSP `script-src` 登记同一哈希（srcdoc iframe 继承父页面策略）。单元测试 `frame_script_is_fixed_and_registered_in_tauri_csp` 校验两处一致，并证实邮件内的 `<script>` 与 `onclick` 仍被剥离。
- 前端 `MessageBubble` 监听 `window.message`：仅接受来自本气泡 iframe 或全屏层 iframe 的消息；`height`（仅气泡）夹取到 `[120, 520] + 3px` 后设置 iframe 高度（首次以 240px 兜底）；`expand`（仅气泡）打开全屏阅读层；`escape`（两者）关闭全屏阅读层（焦点在 iframe 内时 Esc 也能关闭）。iframe 不再覆盖透明层，可直接滚动/选字/点击链接（外链仍走系统浏览器）；同时在气泡内右上角悬浮主色胶囊按钮 `.bubble-zoom-btn`（`⤢ 放大查看`，`position:absolute; top/right:10px; z-index:3`）作为显式入口，气泡头部只保留 `ⓘ` 安全提示。
- 夜间柔化（设置 `html_night_soften`，默认关）：仅当 `data-theme=dark` 且开关开启时，前端向文档 `</head>` 前注入样式 `html{background:#12151c!important} body{filter:invert(1) hue-rotate(180deg);background:#fff} img,video,picture,canvas{filter:invert(1) hue-rotate(180deg)}`（滤镜放在 body 上，避免 root 滤镜破坏背景填充；媒体二次反色保持原色）。

### 9.2 对话视图

- 默认显示模式：`htmlMode` 默认值 = `hasHtml && !hasQuoted`（有引用→去引用正文；无引用的富文本→原文图文）；每封可经「正文｜原文」分段开关覆盖。`ConversationView` 汇总每封实际是否显示原文，底部 `.readonly-bar` 文案随模式变化。
- 工具行：`回复` 为 `.btn-primary`，`回复全部/转发/翻译` 为 `.btn-subtle`，显示模式为 `.mode-seg`，右侧「详情」为 `.details-toggle`；「详情」面板默认只列收发件人/时间/主题与被剥离引用，Message-ID 与原始纯文本收进 `<details class="tech-details">`。
- 远程图片行：仅当 `htmlBlocked` 含 `class="remote-img-blocked"`（占位标记而非基础样式类名）时渲染，文案为中性灰「远程图片：未加载/已加载」。
- 就地回复：`ConversationView` 底部 `.inline-reply` 固定在对话列，默认回复最新一封非本人邮件；输入防抖 1.5s 调用 `save_draft`（`kind=reply`、`reply_to` 目标消息）并在切换对话/卸载时兜底保存；发送经 5 秒撤销窗口后调用 `App.quickReply` → `send_message`（`accountId:null`、`kind:"reply"`、`to/subject` 留空由后端 `prepare_send` 自动补齐收件人与主题并附引用，`draftId` 发送后由后端删除）；「展开完整编辑器」先删除临时草稿，再以 `initialBody` 打开 `ComposeModal`。

### 9.3 撰写窗、列表与设置

- `ComposeModal`：关闭（取消/✕/遮罩）走 `requestClose()`——与打开时快照比较，有改动则立即保存草稿后再关闭，失败则留在弹窗提示；新增发件账号下拉（`accounts`/`activeAccount`/`globalSignature`），`send_message` 使用所选 `accountId`；`SendResult` 新增 `accountId`，`App.onSent` 在发件账号 ≠ 当前激活账号时调用 `switch_account` 并刷新定位。
- 会话卡片：`ThreadSummary` 增加 `latestFromAddress`、`latestFromIsMe`（`thread_summaries` 比较发件地址与当前账号邮箱）；前端 `util.ts` 新增 `displayNameFor/avatarFor/parseFrom`：正常显示名优先，`noreply` 类或无显示名回退域名主体，头像配色始终按地址哈希；`thread-row1` 为发件人显示名 + 时间、`row2` 主题、`row3` 摘要 + 多封时灰色「N 封」+ 星标 + 未读红标。
- 布局：`.main` 使用 `--side-w / --list-w` 变量与 `minmax(0,1fr)` 阅读列；`no-side / no-list` 改写列模板并隐藏对应栏；断点 `1280px`（216/304）、`1080px`（190/272）；顶栏新增侧栏/列表显隐开关（localStorage 记忆）。
- 设置弹窗：左侧 `.settings-nav` 6 个标签（外观/阅读/翻译/账号/存储/关于），同一时间只渲染一个 section；外观页新增「夜间 HTML 柔化」；`SettingsView/SettingsUpdate` 增加 `html_night_soften`；技术参数（Message-ID、原始文本、SMTP 主机端口）从默认视图移除或折叠。
- 配色：`--sub` 调深至 `#5b6474`；我方气泡改为淡紫蓝底（`#eef1ff` / 深色 `#252d52`），并同步翻译块、附件卡、链接按钮等内嵌元素与深色变体；深色主题设置 `color-scheme: dark`；搜索框移到侧栏顶部并新增清除按钮与 `?` 帮助弹层。
- 验证：`E:/rust-target/v04_e2e.py`（16 项场景）全部通过；截图见 `docs/screenshots/v04-*.png`。
