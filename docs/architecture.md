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
│ src-tauri/  命令层（33 个命令） + 窗口/外链/日志               │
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
| `storage` | SQLite（bundled）持久化、FTS5 trigram 全文索引、账号/凭据（DPAPI）、消息/线程/文件夹、设置、草稿与附件文件存储、同步水位 | 19 |
| `mail-send` | 构建回复/回复全部/转发 MIME（含原邮件引用与附件）、SMTP 发送（明文/TLS、PLAIN/LOGIN/XOAUTH2） | 13 |
| `oauth2` | OAuth2 授权码 + PKCE S256、本地回环回调、token 交换与刷新（Gmail/Outlook 可配置端点） | 5 |
| `translate` | 本地离线英译中：ONNX Runtime C API shim（运行时 LoadLibrary `onnxruntime.dll`）+ OPUS-MT 量化 ONNX（encoder/decoder/decoder_with_past）+ `tokenizers`；模型下载与 SHA-256 校验、语言检测、段落切分、译文缓存键 | 6 (+1 ignored) |
| `src-tauri` | Tauri 2 窗口、33 个命令、IMAP 拉取与增量同步、外链校验、日志轮转 | 20 |

合计 112 项 Rust 测试通过（另有 1 项需要本机模型/运行时的 `#[ignore]` 测试）。

## 3. 数据模型（SQLite）

数据库文件位于 `%APPDATA%\app.mailthread.desktop\mail.db`，附件/草稿附件分别保存为 `attachments/` 与 `draft-attachments/` 下的普通文件。

| 表 | 关键字段 | 说明 |
|---|---|---|
| `account` | email, display_name, provider, imap_*, smtp_*, auth_kind, oauth_* | 账号配置（不含明文凭据） |
| `secret` | account_id, blob | DPAPI 加密后的密码/授权码/OAuth2 令牌 |
| `message` | msg_key, folder, uid, message_id, in_reply_to_json, references_json, subject, from/to/cc/bcc_json, reply_to_json, date_timestamp, body_text, body_html, is_read, is_starred, thread_id | `UNIQUE(account_id, msg_key)`；重复同步保留本地已读/星标/文件夹状态 |
| `message_fts` | subject, body, sender, recipients | FTS5 虚拟表（`tokenize='trigram'`，rowid = message.id） |
| `attachment` | message_ref, idx, filename, content_type, size, is_inline, content_id, local_path | 附件元数据；字节存文件 |
| `thread` | account_id, subject, … | 归并后的对话 |
| `folder_sync` | account_id, folder, uid_validity, last_uid, uid_next, last_sync_at | 增量同步水位 |
| `setting` | key, value | 外观、远程图片策略与白名单、同步间隔、签名等 |
| `draft` / `draft_attachment` | … | 草稿与草稿附件元数据（附件字节存文件，`ON DELETE CASCADE`） |
| `translation_cache` | message_id, target_lang, model_id, source_hash, translated_text, created_at | 本地离线译文缓存；复合主键 `(message_id, target_lang, model_id)`；消息/账号删除时清理 |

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

- 本地已读/星标/归档/删除不回写 IMAP，也不同步已有邮件的服务器标志变化。
- 仅同步收件箱；不支持加载更早分页、Sent/自定义文件夹同步。
- `cid:` 内嵌图片暂显示占位；`data:image/svg+xml` 明确拒绝；CSS 变量/动画/外链字体不保留。
- 自研清洗器不是完整 HTML5 解析器，建议第三方审计与 fuzz。
- 暂无自动更新与代码签名。
