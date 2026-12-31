# 对话式邮箱 MailThread

[![CI](https://github.com/YangFan666366/MailThread/actions/workflows/ci.yml/badge.svg)](https://github.com/YangFan666366/MailThread/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/YangFan666366/MailThread?display_name=tag&sort=semver)](https://github.com/YangFan666366/MailThread/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

> 一个本地优先的开源桌面邮件客户端：把邮件往来还原成聊天式的上下文时间线，像看聊天记录一样读邮件。

MailThread（对话式邮箱）会把同一主题的往来邮件自动归并成一个「对话」，按时间从上到下排列成聊天气泡，并自动剥离重复引用的旧内容、签名和免责声明，只留下每封邮件真正新说的内容。支持完整 HTML 图文邮件（保留邮件自带 CSS / 表格 / 排版）、沙箱安全渲染、默认阻止远程图片，所有数据只保存在本机。

![主界面](docs/screenshots/conversation.png)

## 功能特性

- **对话视图**：同一话题的邮件自动归并为对话；**默认只显示去掉引用、签名与免责声明后的干净正文**，可展开查看被剥离原文；HTML 邮件可在「正文（去引用）」与「原文（完整图文）」间一键切换。
- **HTML 图文渲染与全屏阅读**：保留邮件自带 CSS、表格、图片；`srcdoc` 沙箱 iframe + CSP 双重防线，气泡按内容自适应高度（上限 520px、超出内部滚动）；气泡内右上角有醒目的**「⤢ 放大查看」**按钮，也可**直接单击气泡正文**一键放大全屏阅读（Esc 或点遮罩关闭）。
- **远程图片默认阻止**：防止追踪像素；可逐封「加载远程图片」、「始终允许此发件人」或调整全局策略。
- **传统视图**：邮件列表 + 阅读区，与对话视图共享同一份本地数据。
- **撰写与发送**：新邮件、回复、回复全部、转发、附件；支持 SMTP（密码 / 授权码 / XOAUTH2）；发送成功自动存入「已发送」并归并回对应对话。
- **草稿**：手动保存 + 自动保存，支持草稿附件（文件存储），发送成功后自动移除。
- **本地全文搜索**：SQLite FTS5（trigram），短查询自动回退 `LIKE`。
- **组织与整理**：星标、已读/未读、归档、删除（垃圾箱）、多账号切换。
- **真增量同步 + 实时收信**：记录收件箱 `UIDVALIDITY` 与 UID 水位，只拉新邮件；远端删除自动对账；`UIDVALIDITY` 变化自动重建。后台线程使用 **IMAP IDLE** 监听当前账号，新邮件到达即同步并在界面提示（服务器不支持 IDLE 时退化为每 60 秒轮询）；系统托盘提供「打开主窗口 / 立即同步 / 退出」。
- **双向状态同步**：已读/未读、星标、归档、删除（移入垃圾箱）在本地立即生效，同时进入持久化回写队列（`outbox`），后台通过 `UID STORE` / `UID MOVE`（或 `COPY + \Deleted + EXPUNGE`）回写服务器，失败自动重试；下次同步会把服务器上其它客户端的 `\Seen` / `\Flagged` 变化回填到本地（有本地待回写操作时不会被旧值覆盖）。
- **加载更早邮件**：收件箱每次基线/增量只取最近 30 封；点击列表顶部「加载更早」按日期边界向服务器再取 30 封更早邮件（不影响增量水位）。
- **`cid:` 内嵌图片**：把 `cid:` 引用解析为内嵌附件的 `data:image/...` 地址（仅安全位图类型、≤10MB），新闻简报的 logo / 内嵌截图直接显示，不再显示占位；内嵌图片不再重复列在附件区。
- **账号编辑与账号级签名**：设置 → 账号管理可点「编辑」修改显示名、签名（留空回退全局签名）、IMAP/SMTP 服务器与端口，以及可选更新密码/授权码，无需删除重加。
- **撤销发送**：点击发送后有 5 秒倒计时，可点「撤销发送」返回继续编辑或「立即发送」跳过等待。
- **批量整理与快捷键**：对话列表支持复选框 / 全选与批量已读、未读、归档、删除；快捷键 `j/k` 切换邮件、`r` 回复、`s` 星标、`a` 归档、`u` 标为未读、`/` 聚焦搜索。
- **高级搜索**：在全文检索基础上支持 `from:`、`subject:`、`has:attachment`、`is:unread` / `is:read` / `is:starred`、`before:YYYY-MM-DD`、`after:YYYY-MM-DD` 及双引号短语组合。
- **安全提示**：发件人显示名中包含与真实 From 地址不一致的邮箱地址时，在气泡与阅读区给出仿冒提醒；顶层加入 React 错误边界，界面异常时显示错误信息与「重新加载界面」而不是白屏。
- **数据备份**：设置 → 存储位置可「备份数据」（SQLite `VACUUM INTO` 一致性快照 + 附件/草稿附件文件，不含可重新下载的翻译模型与日志）与「打开数据目录」。
- **本地离线翻译（英 → 简体中文）**：在「设置 → 翻译」开启后，消息气泡与传统视图出现「翻译」按钮；使用 ONNX Runtime + OPUS-MT 量化模型在本机 CPU 推理，**翻译全程不联网、不上传邮件内容**；支持「对照 / 仅译文 / 仅原文」、按消息缓存译文；只翻译去除引用/签名后的新内容；首次需下载约 168MB 模型（SHA-256 校验）。
- **就地回复框（v0.4.1）**：输入框随内容自动增高（约 2 行起，最高 160px，超出框内滚动）；回复区顶部边框的细小把手可上下拖动调高（向上拖整体上移、占用上方邮件区域，最高为对话列一半，双击恢复自动高度）；空内容也可直接点「展开完整编辑器」。
- **界面与阅读体验（v0.4.0）**：气泡工具行收敛为「回复」主按钮 + 次要操作，显示模式做成「正文｜原文」分段开关；远程图片提示行只在邮件确实含远程图片时显示（中性灰）；对话列表改为「发件人显示名 → 主题 → 摘要」三行，头像首字取自展示名（`noreply` 回退为域名）、配色按发件地址哈希，多封会话显示灰色「N 封」、未读用红色数字；时间线底部提供**就地回复条**（5 秒撤销、自动保存草稿、可展开完整编辑器）；撰写窗支持**切换发件账号**、关闭前未保存的修改会先存草稿再关闭；设置弹窗改为左侧分组标签页；深色模式提供手动「夜间 HTML 柔化」（默认关，图片保持原色）；辅助文字对比度达到 4.5:1 以上；支持隐藏侧栏/会话列表与 1024px 窄窗自适应。
- **安全与隐私**：凭据与 OAuth2 令牌使用 Windows DPAPI 加密保存在本机；无遥测、无云同步、无上传；离线翻译不产生任何网络请求。

## 下载与安装

前往 [Releases](https://github.com/YangFan666366/MailThread/releases) 下载（当前版本 `v0.4.1`，Windows x64）：

| 文件 | 说明 |
|---|---|
| `MailThread-0.4.1-windows-x64-setup.exe` | 安装版（当前用户目录安装，免管理员权限，创建桌面/开始菜单快捷方式） |
| `MailThread-0.4.1-windows-x64-portable.zip` | 便携版，解压后运行 `mail-desktop.exe` |
| `MailThread-0.4.1-user-guide-zh-CN.pdf` | 面向普通用户的图文使用指南（另见仓库 [docs/user-guide.pdf](docs/user-guide.pdf)） |

首次使用注意：

1. 需要 **Microsoft Edge WebView2 Runtime**（Windows 11 通常已自带；Windows 10 若缺失可安装微软官方 Evergreen Runtime）。
2. 当前安装包未做代码签名，Windows SmartScreen 可能提示「未知发布者」，点「更多信息 → 仍要运行」即可。
3. 添加 QQ / 163 邮箱时，密码栏需填写网页邮箱设置中开启 IMAP/SMTP 后生成的 **授权码**（不是登录密码）；Gmail / Outlook 建议使用 OAuth2 或应用专用密码。详见 [使用指南](docs/user-guide.pdf)。

其他截图：

| 欢迎页 | 添加邮箱账号 |
|---|---|
| ![欢迎页](docs/screenshots/welcome.png) | ![添加账号](docs/screenshots/add-account.png) |

v0.4.0 界面（深色 + 夜间 HTML 柔化 / 1024px 窄窗）：

| 深色 + 夜间柔化 | 1024px 窄窗 |
|---|---|
| ![深色 + 夜间柔化](docs/screenshots/v04-dark-night.png) | ![1024px 窄窗](docs/screenshots/v04-narrow-1024.png) |

## 技术栈与架构

- **桌面壳**：Tauri 2（WebView2） + React 18 / TypeScript / Vite
- **后端**：Rust（stable），SQLite（`rusqlite` bundled，FTS5）
- **邮件协议**：`mail-parser`（MIME 解析）、`imap`（IMAP 增量同步）、`lettre`（SMTP 发送）、`ureq`（OAuth2）
- **安全**：自研 HTML 白名单清洗、CSS 声明级过滤、Windows DPAPI 凭据加密

| 目录 | 说明 |
|---|---|
| `crates/mime-core` | MIME 解析 → 归一化 `Message` 模型 |
| `crates/threading` | 对话归并引擎（独立 crate + 回归语料） |
| `crates/quoting` | 引用 / 签名 / 免责声明剥离（独立 crate + 语料） |
| `crates/html-sanitize` | HTML 白名单清洗、CSS 过滤、CSP 文档、HTML→纯文本 |
| `crates/storage` | SQLite 持久化、FTS5、DPAPI 加密、草稿与附件文件存储 |
| `crates/mail-send` | 回复/转发/附件 MIME 构建 + SMTP / XOAUTH2 |
| `crates/oauth2` | OAuth2 授权码 + PKCE S256、token 交换与刷新 |
| `crates/translate` | 本地离线英译中（ONNX Runtime C API shim + OPUS-MT 量化 ONNX + HF tokenizers、模型下载校验、缓存键） |
| `src-tauri` | Tauri 命令层、IMAP 同步、窗口/外链安全处理 |
| `ui` | React + TypeScript 前端（对话视图 / 传统视图 / 撰写 / 设置） |
| `tools` | mock IMAP / SMTP / OAuth2 服务器、`fetch-mail` CLI、构建辅助 |
| `fixtures` | 回归语料（20 封多来源邮件、100 段归并语料、61 例引用语料等） |
| `packaging` | NSIS 安装包脚本 |

详细设计见 [docs/architecture.md](docs/architecture.md)。

## 从源码构建

环境要求（Windows 10/11 x64）：Rust stable（推荐默认 MSVC 工具链）、Node.js 20+、npm、WebView2 Runtime。

```bash
# 1. 构建前端
cd ui
npm install
npm run build        # tsc + vite → ui/dist

# 2. 运行测试（共 123 项）
cd ..
cargo test --workspace

# 3. 构建桌面程序
cargo build --release -p mail-desktop
```

说明：

- 运行 / 打包桌面端时，`WebView2Loader.dll` 需与 `mail-desktop.exe` 同目录（可以从 cargo 注册表 `webview2-com-sys-*/x64/WebView2Loader.dll` 复制，或使用 `packaging/installer.nsi` 通过 NSIS 3.x 生成安装包）。
- 翻译功能还需要 `onnxruntime.dll`（约 13.6MB，与 exe 同目录）；运行 `python tools/fetch-ort-runtime.py [输出目录]` 可从 PyPI 下载并校验提取到 `dist/windows-x64/`。模型（约 168MB）不随安装包分发，用户在 设置 → 翻译 中点击下载（从 hf-mirror 镜像，逐个文件 SHA-256 校验）后使用。
- 本项目在开发环境中曾使用自定义 `x86_64-pc-windows-gnullvm` 工具链配置（不随仓库发布，`.cargo/config.toml` 已忽略）；常规 MSVC 工具链无需任何专用配置即可构建。

## 测试

全工作区共 **123** 项 Rust 测试通过（另有 1 项需本机模型/运行时的 `#[ignore]` 真模型测试）：

| crate | 测试数 | 覆盖重点 |
|---|---:| ---|
| `mime-core` | 5 | 20 封多来源 `.eml` 解析（编码、附件、内嵌图、Reply-To） |
| `threading` | 15 | 归并规则、100 段语料、合并转发 |
| `quoting` | 13 | 61 例多语言引用/签名/免责声明剥离语料 |
| `html-sanitize` | 17 | XSS、危险协议、CSS 过滤、远程图片策略、CSP、实体、`cid:` 内嵌图解析、文档内固定脚本哈希与 tauri CSP 一致性 |
| `storage` | 24 | SQLite、FTS5、DPAPI、UID 水位、草稿附件文件化、旧库迁移、outbox、结构化搜索、备份 |
| `mail-send` | 13 | 回复/回复全部/转发、附件上限、SMTP、XOAUTH2 |
| `oauth2` | 5 | PKCE S256、token 交换与刷新 |
| `translate` | 6 (+1 ignored) | 语言检测、段落切分、缓存键、tokenizer 修复、模型安装判定、运行时缺失提示；忽略测试验证真实英译中 |
| `mail-desktop` | 25 | 命令层、增量同步/回写/服务器标志回填（mock IMAP）、`cid:` 内嵌图、HTML 文档生成、搜索解析、翻译设置与状态 |

CI 在 Windows 上运行核心 crate 测试与前端构建；界面通过 WebView2 远程调试（CDP）进行端到端验证，并使用 `tools/` 下的 mock 服务器覆盖真实收发流程。

## 安全与隐私

- **本地优先**：所有邮件、附件、草稿、账号与设置保存在 `%APPDATA%\app.mailthread.desktop`，不上传服务器、无遥测。
- **凭据保护**：密码 / 授权码 / OAuth2 令牌使用 Windows DPAPI 加密后存入本地 SQLite，仅当前 Windows 用户可解密。
- **邮件内容安全**：HTML 入库展示前经白名单清洗（移除脚本、事件属性、危险协议等），CSS 逐声明过滤，并在无同源权限的沙箱 iframe 中渲染；iframe 内只放行一段按 SHA-256 哈希登记在 CSP 里的固定脚本（仅上报内容高度、转发「点击放大 / Esc」信号，不读邮件内容），邮件自身的脚本仍被清洗与 CSP 拦截；远程图片默认阻止。
- **外链安全**：邮件内链接经协议校验后交给系统默认浏览器打开，不在应用内加载网页。

漏洞或安全问题请通过 [SECURITY.md](SECURITY.md) 方式私下反馈，不要直接公开 Issue 附带真实邮件内容或凭据。

## 已知限制（v0.4.1 测试版）

- 双向回写覆盖收件箱邮件的已读/星标与归档/删除移动（移动要求服务器存在 `\Archive` / `\Trash` 特殊文件夹或常见同名文件夹；否则操作仅保存在本地并在日志提示重试失败）。已移到本地「归档 / 垃圾箱」的邮件再做星标/已读暂不回写；暂不支持从垃圾箱还原或撤回已归档/删除操作。
- 同步范围以「收件箱」为主：增量 + 「加载更早」（每次 30 封）；「已发送」、垃圾箱、归档与自定义文件夹暂不从服务器同步（发出的邮件保存在本地「已发送」）。
- 实时收信依赖 IMAP IDLE（45 秒周期检查账号切换/断线重连）；不支持 IDLE 的服务器退化为 60 秒轮询。新邮件提示为应用内 toast，暂无系统级桌面通知；关闭窗口仍直接退出应用（托盘图标随进程存在）。
- 账号编辑不改变认证方式：OAuth2 账号令牌过期仍需删除账号重新授权；编辑时留空密码/授权码表示不修改。
- `cid:` 仅解析位图类型（png/jpeg/gif/webp/bmp），SVG 与缺失 Content-ID 继续显示占位；CSS 变量、动画、`@font-face` 外链字体不保留。
- 附件经前端 ↔ 后端以 base64 传递，建议单封总大小 ≤ 25MB。
- 离线翻译当前仅英 → 简体中文；首次下载约 176MB 模型；HTML 邮件的译文以文本块显示在原文上方（保留原图文排版）；机器翻译质量中等（模型为 OPUS-MT 量化版，客套语/长难句可能生硬）。
- 界面仅简体中文，暂无自动更新、代码签名与 macOS/Linux 构建。
- HTML 清洗器为自研白名单实现（非完整 HTML5 解析器），欢迎安全审计与 fuzz。

## 反馈与建议

- **Bug 报告 / 功能建议**：[提交 Issue](https://github.com/YangFan666366/MailThread/issues/new/choose)（已提供表单模板）
- **使用交流与开放讨论**：[GitHub Discussions](https://github.com/YangFan666366/MailThread/discussions)
- **安全漏洞**：请勿公开提交，按 [SECURITY.md](SECURITY.md) 所述方式私下反馈
- 提交前请先搜索是否已有相同 Issue，并**不要附带真实邮件正文、邮箱密码、授权码、OAuth2 令牌或他人隐私**。

## 参与贡献

欢迎提交 Issue / PR，详见 [CONTRIBUTING.md](CONTRIBUTING.md)。核心模块（`threading`、`quoting`）要求附带语料与测试。

## 许可证

[MIT](LICENSE) © 2026 MailThread contributors
