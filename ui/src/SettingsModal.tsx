import { useEffect, useState } from "react";
import { api } from "./api";
import type { AccountInfo, SettingsView } from "./types";
import { humanSize } from "./util";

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
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** 待确认删除的账号（二次确认后才真正删除） */
  const [pendingDelete, setPendingDelete] = useState<AccountInfo | null>(null);
  const [removing, setRemoving] = useState(false);

  useEffect(() => {
    if (!open || !settings) return;
    setTheme(settings.theme === "dark" ? "dark" : "light");
    setRemoteImages(settings.remoteImages === "allow" ? "allow" : "block");
    setSyncMin(settings.syncIntervalMin);
    setSignature(settings.signature);
    setAllowSenders(settings.remoteAllowSenders ?? []);
    setError(null);
    setSaving(false);
    setPendingDelete(null);
    setRemoving(false);
  }, [open, settings]);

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
      });
      onSaved(next);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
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
        <div className="modal-body settings-body">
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
          </section>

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
                  <button
                    className="btn btn-sm btn-danger"
                    onClick={() => setPendingDelete(a)}
                    disabled={saving || removing || pendingDelete !== null}
                  >
                    删除账号…
                  </button>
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
              删除账号的入口只在这里（设置 → 账号管理），不会出现在主界面账号列表上，避免误点。
            </div>
          </section>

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
          </section>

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

          {error && <div className="test-result fail">{error}</div>}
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
    </div>
  );
}
