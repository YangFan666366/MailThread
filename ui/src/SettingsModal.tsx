import { useEffect, useState } from "react";
import { api } from "./api";
import type { AccountInfo, SettingsView, TranslationStatus } from "./types";
import { humanSize } from "./util";
import { AccountEditModal } from "./AccountEditModal";

interface Props {
  open: boolean;
  settings: SettingsView | null;
  accounts: AccountInfo[];
  onClose: () => void;
  onSaved: (next: SettingsView) => void;
  onAccountsChanged: () => Promise<void>;
}

const SYNC_OPTIONS = [
  { value: 0, label: "关闭自动同步（仅手动）" },
  { value: 5, label: "每 5 分钟" },
  { value: 15, label: "每 15 分钟" },
  { value: 30, label: "每 30 分钟" },
  { value: 60, label: "每 60 分钟" },
];

/** 设置弹窗（§4.5）：外观 / 远程图片策略 / 同步频率 / 签名 / 账号管理 / 存储位置 / 关于。 */
export function SettingsModal({
  open,
  settings,
  accounts,
  onClose,
  onSaved,
  onAccountsChanged,
}: Props) {
  const [theme, setTheme] = useState("light");
  const [remoteImages, setRemoteImages] = useState("block");
  const [syncMin, setSyncMin] = useState(15);
  const [signature, setSignature] = useState("");
  const [allowSenders, setAllowSenders] = useState<string[]>([]);
  const [translateEnabled, setTranslateEnabled] = useState(false);
  const [trStatus, setTrStatus] = useState<TranslationStatus | null>(null);
  const [trBusy, setTrBusy] = useState<"download" | "delete" | null>(null);
  const [trError, setTrError] = useState<string | null>(null);
  const [trNote, setTrNote] = useState<string | null>(null);
  const [trConfirmDelete, setTrConfirmDelete] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** 待确认删除的账号（二次确认后才真正删除） */
  const [pendingDelete, setPendingDelete] = useState<AccountInfo | null>(null);
  const [removing, setRemoving] = useState(false);
  const [editingAccount, setEditingAccount] = useState<AccountInfo | null>(null);
  const [backupBusy, setBackupBusy] = useState(false);
  const [backupNote, setBackupNote] = useState<string | null>(null);
  const [backupError, setBackupError] = useState<string | null>(null);
  const [nightSoften, setNightSoften] = useState(false);
  const [tab, setTab] = useState<"look" | "read" | "translate" | "accounts" | "storage" | "about">("look");

  useEffect(() => {
    if (!open || !settings) return;
    setTheme(settings.theme === "dark" ? "dark" : "light");
    setRemoteImages(settings.remoteImages === "allow" ? "allow" : "block");
    setSyncMin(settings.syncIntervalMin);
    setSignature(settings.signature);
    setAllowSenders(settings.remoteAllowSenders ?? []);
    setTranslateEnabled(!!settings.translateEnabled);
    setNightSoften(!!settings.htmlNightSoften);
    setTab("look");
    setError(null);
    setSaving(false);
    setPendingDelete(null);
    setRemoving(false);
    setEditingAccount(null);
    setBackupBusy(false);
    setBackupNote(null);
    setBackupError(null);
    setTrError(null);
    setTrNote(null);
    setTrBusy(null);
    setTrConfirmDelete(false);
  }, [open, settings]);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setTrStatus(null);
    api
      .translationStatus()
      .then((st) => {
        if (!cancelled) setTrStatus(st);
      })
      .catch((e) => {
        if (!cancelled) setTrError(String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [open]);

  if (!open || !settings) return null;

  const save = async () => {
    if (saving) return;
    setError(null);
    setSaving(true);
    try {
      const next = await api.updateSettings({
        theme: theme === "dark" ? "dark" : "light",
        remoteImages: remoteImages === "allow" ? "allow" : "block",
        syncIntervalMin: Number(syncMin) || 0,
        signature,
        remoteAllowSenders: allowSenders,
        translateEnabled,
        translateTargetLang: "zh",
        htmlNightSoften: nightSoften,
      });
      onSaved(next);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  const downloadModel = async () => {
    if (trBusy) return;
    setTrError(null);
    setTrNote(null);
    setTrConfirmDelete(false);
    setTrBusy("download");
    try {
      const st = await api.downloadTranslationModel();
      setTrStatus(st);
      setTrNote("离线翻译模型已安装，并通过 SHA-256 校验。");
    } catch (e) {
      setTrError(String(e));
    } finally {
      setTrBusy(null);
    }
  };

  const deleteModel = async () => {
    if (trBusy) return;
    setTrError(null);
    setTrNote(null);
    setTrBusy("delete");
    try {
      const st = await api.deleteTranslationModel();
      setTrStatus(st);
      setTrConfirmDelete(false);
      setTrNote("离线翻译模型已删除（已安装的原文与译文缓存不受影响）。");
    } catch (e) {
      setTrError(String(e));
    } finally {
      setTrBusy(null);
    }
  };

  const clearTranslationCache = async () => {
    if (trBusy) return;
    setTrError(null);
    setTrNote(null);
    try {
      const n = await api.clearTranslationCache();
      setTrNote(`已清除 ${n} 条译文缓存。`);
    } catch (e) {
      setTrError(String(e));
    }
  };

  const doBackup = async () => {
    if (backupBusy) return;
    setBackupBusy(true);
    setBackupError(null);
    setBackupNote(null);
    try {
      const res = await api.backupData();
      if (res) {
        setBackupNote(
          `备份完成：${res.path}（${humanSize(res.sizeBytes)}，${res.files} 个附件文件）`
        );
      }
    } catch (e) {
      setBackupError(String(e));
    } finally {
      setBackupBusy(false);
    }
  };

  const confirmRemoveAccount = async () => {
    const acc = pendingDelete;
    if (!acc || removing) return;
    setError(null);
    setRemoving(true);
    try {
      await api.deleteAccount(acc.id);
      setPendingDelete(null);
      await onAccountsChanged();
    } catch (e) {
      setError(String(e));
    } finally {
      setRemoving(false);
    }
  };

  const syncChoices = SYNC_OPTIONS.some((o) => o.value === syncMin)
    ? SYNC_OPTIONS
    : [...SYNC_OPTIONS, { value: syncMin, label: `每 ${syncMin} 分钟（自定义）` }].sort(
        (a, b) => a.value - b.value
      );

  return (
    <div
      className="modal-mask"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget && !saving && !removing) onClose();
      }}
    >
      <div className="modal settings-modal">
        <div className="modal-head">
          <h3>设置</h3>
          <button className="icon-btn" onClick={onClose} disabled={saving} title="关闭">
            ✕
          </button>
        </div>
        <div className="settings-layout">
          <nav className="settings-nav" role="tablist" aria-label="设置分组">
            <button
              type="button"
              role="tab"
              aria-selected={tab === "look"}
              className={`settings-nav-btn ${tab === "look" ? "active" : ""}`}
              onClick={() => setTab("look")}
            >
              外观
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "read"}
              className={`settings-nav-btn ${tab === "read" ? "active" : ""}`}
              onClick={() => setTab("read")}
            >
              阅读
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "translate"}
              className={`settings-nav-btn ${tab === "translate" ? "active" : ""}`}
              onClick={() => setTab("translate")}
            >
              翻译
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "accounts"}
              className={`settings-nav-btn ${tab === "accounts" ? "active" : ""}`}
              onClick={() => setTab("accounts")}
            >
              账号
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "storage"}
              className={`settings-nav-btn ${tab === "storage" ? "active" : ""}`}
              onClick={() => setTab("storage")}
            >
              存储
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "about"}
              className={`settings-nav-btn ${tab === "about" ? "active" : ""}`}
              onClick={() => setTab("about")}
            >
              关于
            </button>
          </nav>
          <div className="modal-body settings-body">
            {tab === "look" && (
              <>
            <section className="settings-section">
              <div className="settings-title">外观</div>
              <div className="radio-row">
                <label className={`radio-pill ${theme === "light" ? "active" : ""}`}>
                  <input
                    type="radio"
                    name="theme"
                    checked={theme === "light"}
                    onChange={() => setTheme("light")}
                  />
                  浅色
                </label>
                <label className={`radio-pill ${theme === "dark" ? "active" : ""}`}>
                  <input
                    type="radio"
                    name="theme"
                    checked={theme === "dark"}
                    onChange={() => setTheme("dark")}
                  />
                  深色
                </label>
              </div>
              <div className="settings-row">
                <div>
                  <div className="settings-label">夜间 HTML 柔化</div>
                  <div className="settings-hint">
                    深色主题下把白底 HTML 正文柔和压暗（图片、视频保持原色）；默认关闭，避免把彩色邮件改脏。
                  </div>
                </div>
                <label className="switch-line">
                  <input
                    type="checkbox"
                    checked={nightSoften}
                    onChange={(e) => setNightSoften(e.target.checked)}
                  />
                  <span>{nightSoften ? "已开启" : "已关闭"}</span>
                </label>
              </div>
            </section>
              </>
            )}
            {tab === "read" && (
              <>
            <section className="settings-section">
              <div className="settings-title">邮件阅读</div>
              <div className="settings-row">
                <div>
                  <div className="settings-label">远程图片加载策略</div>
                  <div className="settings-hint">
                    HTML 邮件里的远程图片/追踪像素默认不加载（防追踪）；也可在阅读单封邮件时临时放行。
                  </div>
                </div>
                <div className="radio-col">
                  <label className="radio-line">
                    <input
                      type="radio"
                      name="remote"
                      checked={remoteImages === "block"}
                      onChange={() => setRemoteImages("block")}
                    />
                    默认阻止（推荐）
                  </label>
                  <label className="radio-line">
                    <input
                      type="radio"
                      name="remote"
                      checked={remoteImages === "allow"}
                      onChange={() => setRemoteImages("allow")}
                    />
                    默认允许
                  </label>
                </div>
              </div>
              <div>
                <div className="settings-label">远程图片发件人白名单（{allowSenders.length}）</div>
                <div className="settings-hint">
                  白名单里的发件人邮件自动加载远程图片（仅邮箱地址 / @域名 / 域名）；阅读单封邮件时也可点「始终允许此发件人」加入。
                </div>
                {allowSenders.length > 0 && (
                  <div className="allow-list">
                    {allowSenders.map((e) => (
                      <span key={e} className="allow-chip">
                        {e}
                        <button
                          className="allow-chip-x"
                          title="从白名单移除"
                          onClick={() => setAllowSenders((cur) => cur.filter((x) => x !== e))}
                        >
                          ✕
                        </button>
                      </span>
                    ))}
                  </div>
                )}
              </div>
              <div className="settings-row">
                <div>
                  <div className="settings-label">同步频率</div>
                  <div className="settings-hint">
                    应用运行期间按间隔重新拉取当前账号收件箱（IMAP，去重入库）；0 表示关闭。演示账号不参与自动同步。
                  </div>
                </div>
                <select
                  className="select-input"
                  value={syncMin}
                  onChange={(e) => setSyncMin(Number(e.target.value))}
                >
                  {syncChoices.map((o) => (
                    <option key={o.value} value={o.value}>
                      {o.label}
                    </option>
                  ))}
                </select>
              </div>
              <label className="field">
                <span>签名（新写 / 回复时自动填入正文，可再编辑）</span>
                <textarea
                  className="compose-body settings-signature"
                  rows={4}
                  value={signature}
                  onChange={(e) => setSignature(e.target.value)}
                  placeholder={"例如：\n张三\n销售部\n电话：13800000000"}
                />
              </label>
            </section>
              </>
            )}
            {tab === "translate" && (
              <>
            <section className="settings-section">
              <div className="settings-title">翻译（本地离线）</div>
              <div className="settings-row">
                <div>
                  <div className="settings-label">启用邮件翻译按钮</div>
                  <div className="settings-hint">
                    开启后，对话气泡与传统视图会出现「翻译」按钮：把英文邮件的新内容（已去除引用/签名）译成简体中文。模型在本机运行，不联网、不上传邮件内容。
                  </div>
                </div>
                <label className="switch-line">
                  <input
                    type="checkbox"
                    checked={translateEnabled}
                    onChange={(e) => setTranslateEnabled(e.target.checked)}
                  />
                  <span>{translateEnabled ? "已开启" : "已关闭"}</span>
                </label>
              </div>
              <div className="settings-row">
                <div>
                  <div className="settings-label">离线翻译模型（英 → 简体中文）</div>
                  <div className="settings-hint">
                    OPUS-MT 量化模型，下载约{" "}
                    {Math.round(((trStatus?.downloadSizeBytes ?? 175693434) as number) / 1024 / 1024)} MB；
                    首次下载需要联网，之后翻译完全离线。运行时：
                    {trStatus
                      ? trStatus.runtimeAvailable
                        ? `已就绪（onnxruntime ${trStatus.runtimeVersion || "1.20"}）`
                        : "不可用（缺少 onnxruntime.dll，请使用完整安装包）"
                      : "检测中…"}
                    {trStatus?.modelInstalled
                      ? `；已安装，占用 ${humanSize(trStatus.modelSizeBytes)}。`
                      : "；尚未安装。"}
                  </div>
                  {trStatus?.modelDir && (
                    <div className="settings-hint mono">{trStatus.modelDir}</div>
                  )}
                  {trStatus && !trStatus.runtimeAvailable && trStatus.runtimeError && (
                    <div className="settings-hint translate-warn">{trStatus.runtimeError}</div>
                  )}
                </div>
                <div className="translate-actions">
                  {trStatus?.modelInstalled ? (
                    <>
                      <span className="badge-ok">已安装</span>
                      {trConfirmDelete ? (
                        <>
                          <button
                            className="btn btn-sm btn-danger-solid"
                            onClick={() => void deleteModel()}
                            disabled={trBusy !== null}
                          >
                            {trBusy === "delete" ? "删除中…" : "确认删除模型"}
                          </button>
                          <button
                            className="btn btn-sm"
                            onClick={() => setTrConfirmDelete(false)}
                            disabled={trBusy !== null}
                          >
                            取消
                          </button>
                        </>
                      ) : (
                        <button
                          className="btn btn-sm btn-danger"
                          onClick={() => setTrConfirmDelete(true)}
                          disabled={trBusy !== null}
                        >
                          删除模型
                        </button>
                      )}
                    </>
                  ) : (
                    <button
                      className="btn btn-sm btn-primary"
                      onClick={() => void downloadModel()}
                      disabled={trBusy !== null}
                      title="从镜像下载并通过 SHA-256 校验（约 176MB）"
                    >
                      {trBusy === "download" ? "下载中（约 168MB）…" : "下载翻译模型"}
                    </button>
                  )}
                </div>
              </div>
              <div className="settings-row">
                <div>
                  <div className="settings-label">译文缓存</div>
                  <div className="settings-hint">
                    已翻译的邮件按「消息 + 模型 + 原文哈希」缓存到本地 SQLite，重复打开不重算；清除后下次翻译会重新推理。
                  </div>
                </div>
                <button
                  className="btn btn-sm"
                  onClick={() => void clearTranslationCache()}
                  disabled={trBusy !== null}
                >
                  清除译文缓存
                </button>
              </div>
              {trError && <div className="test-result fail">翻译设置：{trError}</div>}
              {trNote && <div className="test-result ok">{trNote}</div>}
              <div className="settings-hint">
                当前仅支持英译简体中文；HTML 邮件保留原图文排版，译文以文本块显示在原文上方；模型许可 Apache-2.0（Helsinki-NLP/opus-mt-en-zh，ONNX 导出 Xenova），ONNX Runtime 为 MIT。
              </div>
            </section>
              </>
            )}
            {tab === "accounts" && (
              <>
            <section className="settings-section">
              <div className="settings-title">账号管理（{accounts.length}）</div>
              {accounts.length === 0 && <div className="muted small">还没有账号。请关闭设置后在主界面「＋ 添加账号」。</div>}
              <ul className="settings-accounts">
                {accounts.map((a) => (
                  <li key={a.id} className="settings-account">
                    <div className="settings-account-main">
                      <div className="settings-account-email">
                        {a.email}
                        {a.active ? <span className="mini-pill">当前</span> : null}
                      </div>
                      <div className="muted small">
                        {a.provider}
                        {a.authKind === "oauth2" ? " · OAuth2" : " · 密码/授权码"}
                        {a.demo ? " · 演示数据" : ""} · {a.threadCount} 对话 / {a.messageCount} 封 · 凭据
                        {a.hasSecret ? "已加密保存" : "未保存"}
                      </div>
                    </div>
                    <div className="account-actions">
                      <button
                        className="btn btn-sm"
                        onClick={() => {
                          setPendingDelete(null);
                          setEditingAccount(a);
                        }}
                        disabled={saving || removing}
                        title="修改显示名、账号签名、服务器配置或密码/授权码"
                      >
                        编辑
                      </button>
                      <button
                        className="btn btn-sm btn-danger"
                        onClick={() => setPendingDelete(a)}
                        disabled={saving || removing || pendingDelete !== null}
                      >
                        删除账号…
                      </button>
                    </div>
                  </li>
                ))}
              </ul>
              {pendingDelete && (
                <div className="confirm-box" role="alertdialog" aria-label="确认删除账号">
                  <div className="confirm-title">确认删除账号？</div>
                  <div className="confirm-text">
                    将删除 <b>{pendingDelete.email}</b> 的本地缓存邮件、草稿、全文索引与加密凭据
                    （服务器上的邮件不受影响）。删除后需重新「添加账号」并再次输入授权码 / 重新授权才能恢复。
                  </div>
                  <div className="confirm-actions">
                    <button
                      className="btn btn-sm"
                      onClick={() => setPendingDelete(null)}
                      disabled={removing}
                    >
                      取消
                    </button>
                    <button
                      className="btn btn-sm btn-danger-solid"
                      onClick={confirmRemoveAccount}
                      disabled={removing}
                    >
                      {removing ? "删除中…" : "确认删除账号"}
                    </button>
                  </div>
                </div>
              )}
              <div className="settings-hint">
                点「编辑」可修改显示名、账号级签名（覆盖全局签名）、IMAP/SMTP 服务器与密码/授权码，无需删除重加。
                删除账号的入口只在这里（设置 → 账号管理），不会出现在主界面账号列表上，避免误点。
              </div>
            </section>
              </>
            )}
            {tab === "storage" && (
              <>
            <section className="settings-section">
              <div className="settings-title">存储位置（本地优先）</div>
              <div className="kv-grid">
                <span>数据目录</span>
                <span className="mono">{settings.dataDir}</span>
                <span>数据库</span>
                <span className="mono">
                  {settings.dbPath}（{humanSize(settings.dbSizeBytes)}）
                </span>
                <span>应用日志</span>
                <span className="mono">{settings.logPath}</span>
              </div>
              <div className="settings-hint">
                邮件缓存、全文索引、设置与草稿都在本地 SQLite；凭据经 Windows DPAPI 加密后存入数据库，不落明文。
              </div>
              <div className="storage-actions">
                <button
                  className="btn btn-sm"
                  onClick={() => void doBackup()}
                  disabled={backupBusy}
                  title="选择保存目录；生成数据库一致性快照并复制附件/草稿附件（不含可重新下载的翻译模型与日志）"
                >
                  {backupBusy ? "备份中…" : "备份数据…"}
                </button>
                <button
                  className="btn btn-sm"
                  onClick={() => {
                    api.openDataDir().catch((e) => setBackupError(String(e)));
                  }}
                  title="用系统文件管理器打开本地数据目录"
                >
                  打开数据目录
                </button>
              </div>
              {backupError && <div className="test-result fail">备份：{backupError}</div>}
              {backupNote && <div className="test-result ok">{backupNote}</div>}
              <div className="settings-hint">
                备份目录内是标准的 mail.db 与附件文件：换机时把它们放回数据目录即可恢复；恢复前请先退出应用。
                凭据由 DPAPI 加密，只有同一 Windows 账户可解密。
              </div>
            </section>
              </>
            )}
            {tab === "about" && (
              <>
            <section className="settings-section">
              <div className="settings-title">关于</div>
              <div className="kv-grid">
                <span>版本</span>
                <span>v{settings.version}（测试版）</span>
                <span>开源协议</span>
                <span>{settings.license}</span>
                <span>GitHub</span>
                <span>
                  {settings.githubUrl ? (
                    <a href={settings.githubUrl} target="_blank" rel="noopener noreferrer">
                      {settings.githubUrl}
                    </a>
                  ) : (
                    "开源发布后提供"
                  )}
                </span>
              </div>
            </section>
              </>
            )}
            {error && <div className="test-result fail">{error}</div>}
          </div>
        </div>
        <div className="settings-foot">
          <button className="btn" onClick={onClose} disabled={saving}>
            取消
          </button>
          <button className="btn btn-primary" onClick={save} disabled={saving}>
            {saving ? "保存中…" : "保存设置"}
          </button>
        </div>
      </div>
      <AccountEditModal
        account={editingAccount}
        onClose={() => setEditingAccount(null)}
        onSaved={async () => {
          setEditingAccount(null);
          await onAccountsChanged();
        }}
      />
    </div>
  );
}
