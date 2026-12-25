# 贡献指南

感谢关注「对话式邮箱（MailThread）」。本项目是本地优先的开源桌面邮件客户端：把邮件往来还原成聊天式的上下文时间线。欢迎 Issue、文档改进、缺陷修复与新功能建议。

## 开发环境

- Windows 10/11 x64（当前主要支持平台；WebView2 Runtime 通常已自带）
- Rust stable（推荐默认 `x86_64-pc-windows-msvc` 工具链，通过 [rustup](https://rustup.rs/) 安装）
- Node.js 20+ / npm 10+
- Visual Studio Build Tools（MSVC C++ 生成工具；`rusqlite` bundled 需编译 SQLite C 源码）
- 可选：NSIS 3.x（生成安装包时使用）

## 本地构建

```bash
# 1. 前端（生成 ui/dist，Tauri 构建时需要）
cd ui
npm install
npm run build

# 2. 测试（112 项通过 + 1 项忽略的真模型测试）
cd ..
cargo test --workspace

# 3. 构建桌面程序（release）
cargo build --release -p mail-desktop
```

运行注意事项：

- `WebView2Loader.dll` 需要放在 `mail-desktop.exe` 同目录。可从 cargo 注册表 `webview2-com-sys-<版本>/x64/WebView2Loader.dll` 复制，或从 Release 的便携包中获取。
- 翻译功能需要 `onnxruntime.dll` 与 exe 同目录：`python tools/fetch-ort-runtime.py` 会从 PyPI 下载并校验（或从 Release 便携包获取）。翻译模型约 168MB，不放入仓库/安装包；开发时在「设置 → 翻译」点击下载（默认从 hf-mirror 获取，可用环境变量 `MAILTHREAD_MODEL_MIRROR` 覆盖镜像地址）。`onnxruntime.dll` 缺失时其余功能不受影响。
- 本仓库不包含 `.cargo/config.toml`（不同机器的工具链/缓存位置不同）；如需自定义 target-dir 等，请自行在本地 `.cargo/config.toml` 中配置（已加入 `.gitignore`）。
- 生成安装包：使用 NSIS 3.x 执行 `packaging/installer.nsi`（需先准备 `dist/windows-x64/` 下的 exe、`WebView2Loader.dll`、`README.md`、`LICENSE`、`icon.ico`）。

## 项目约定

- **核心模块独立**：`crates/threading`（对话归并）与 `crates/quoting`（引用剥离）必须保持独立 crate，并附带回归语料与测试；修改规则时请同步新增语料。
- **测试**：新增/修改功能请补充对应单元测试或端到端验证；提交前运行 `cargo test --workspace` 和 `npm run build`。
- **安全**：邮件 HTML 渲染相关改动必须维持白名单清洗、沙箱 iframe（禁止 `allow-scripts` / `allow-same-origin`）、CSP 与远程图片默认阻止策略；不要提交真实邮箱凭据、授权码、真实邮件原文或含个人信息的数据库/截图。
- **代码风格**：Rust 使用 `cargo fmt`；TypeScript/React 保持现有结构与命名；提交说明简洁说明改动目的。
- **范围**：功能变更尽量聚焦，不在同一个 PR 中混入无关重构。

## 目录速览

```
crates/mime-core     MIME 解析 → 归一化 Message 模型
crates/threading     对话归并引擎
crates/quoting       引用 / 签名 / 免责声明剥离
crates/html-sanitize HTML 清洗、CSS 过滤、CSP、HTML→纯文本
crates/storage       SQLite、FTS5、DPAPI、草稿与附件文件存储
crates/mail-send     MIME 构建 + SMTP / XOAUTH2
crates/oauth2        OAuth2 授权码 + PKCE
crates/translate     本地离线英译中（ONNX Runtime + OPUS-MT，模型下载校验与缓存键）
src-tauri            Tauri 2 桌面壳与命令层
ui                   React 18 + TypeScript + Vite 前端
tools                mock IMAP / SMTP / OAuth2 服务器、fetch-mail CLI
fixtures             回归语料与样本邮件
packaging            NSIS 安装包脚本
docs                 架构文档、使用指南、截图
```

## 提交 PR

1. Fork 并创建分支。
2. 完成改动与测试，并在 PR 描述中说明动机、方案与验证方式（附截图更好）。
3. 涉及界面改动的 PR 请附上浅色/深色主题截图。
4. 提交即表示你同意你的贡献以 [MIT License](LICENSE) 发布。
