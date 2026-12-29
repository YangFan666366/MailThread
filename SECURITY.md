# 安全策略

## 报告漏洞

如果你发现安全问题（例如 HTML 清洗绕过 / XSS、协议处理缺陷、凭据保护问题），请不要直接公开 Issue，尽量通过以下方式私下反馈：

- 使用 GitHub 仓库的 [Security Advisories](https://github.com/YangFan666366/MailThread/security/advisories/new) 新建私密报告（推荐）；或
- 联系维护者（GitHub：[@YangFan666366](https://github.com/YangFan666366)）。

报告时请说明影响版本、复现步骤与可能的影响。**请勿附带真实的邮箱密码、授权码、OAuth2 令牌或真实邮件原文**；如需样例，请使用自造的脱敏 HTML/邮件内容。

## 范围

- 邮件 HTML/CSS 清洗与沙箱渲染（`crates/html-sanitize`、`ui/src/ConversationView.tsx`、`TraditionalView.tsx`）
- 外链处理与协议校验（`src-tauri/src/main.rs` 的 `is_openable_external` / `open_browser`）
- 本地凭据加密（`crates/storage` 的 DPAPI 实现）
- 离线翻译（`crates/translate`、`onnxruntime.dll` 加载、模型下载校验；翻译过程不应产生网络请求、不应记录邮件内容）
- IMAP/SMTP/OAuth2 协议处理（含双向回写 outbox 与 IDLE 监听）

## 安全设计摘要

- 邮件 HTML 经白名单清洗后在无同源权限的 `srcdoc` 沙箱 iframe 中渲染，并附加 CSP 作为第二道防线；iframe 内仅放行一段按 SHA-256 哈希登记在 CSP 的固定脚本（读取内容高度、转发「点击放大 / Esc」信号），不接触邮件数据，邮件自身的脚本仍被清洗与拦截。
- 远程图片默认阻止，仅允许 `data:image` 位图；CSS `url()` 遵循同一策略。
- 账号凭据与 OAuth2 令牌使用 Windows DPAPI 加密保存，仅当前 Windows 用户可解密。
- 应用不包含遥测，不上传本地数据。
- 本地翻译只在本机进程内运行，邮件内容不发送给任何在线翻译服务；翻译模型首次从固定镜像下载并做 SHA-256 校验。
- IMAP 回写队列只发送已读/星标/移动指令，不上传邮件正文；账号编辑密码留空不会覆盖已有加密凭据。
- 发件人显示名包含其它邮箱地址时给出仿冒提醒；数据备份为本地文件，凭据保持 DPAPI 加密。

## 支持版本

当前仅维护最新发布版本（`v0.4.x` 测试版）。
