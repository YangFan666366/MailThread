import { useEffect, useState } from "react";
import { api } from "./api";
import type { AccountInfo } from "./types";

interface Props {
  account: AccountInfo | null;
  onClose: () => void;
  onSaved: (acc: AccountInfo) => void | Promise<void>;
}

/** 编辑账号资料与服务器配置（不改变认证方式；密码/授权码留空则保持不变）。 */
export function AccountEditModal({ account, onClose, onSaved }: Props) {
  const [email, setEmail] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [signature, setSignature] = useState("");
  const [password, setPassword] = useState("");
  const [imapHost, setImapHost] = useState("");
  const [imapPort, setImapPort] = useState(993);
  const [tls, setTls] = useState(true);
  const [smtpHost, setSmtpHost] = useState("");
  const [smtpPort, setSmtpPort] = useState(465);
  const [smtpTls, setSmtpTls] = useState(true);
  const [smtpPlain, setSmtpPlain] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!account) return;
    setEmail(account.email);
    setDisplayName(account.displayName);
    setSignature(account.signature ?? "");
    setPassword("");
    setImapHost(account.imapHost);
    setImapPort(account.imapPort);
    setTls(account.tls);
    setSmtpHost(account.smtpHost);
    setSmtpPort(account.smtpPort);
    setSmtpTls(account.smtpTls);
    setSmtpPlain(account.smtpPlain);
    setError(null);
    setSaving(false);
  }, [account]);

  if (!account) return null;

  const save = async () => {
    if (saving) return;
    setError(null);
    setSaving(true);
    try {
      const updated = await api.updateAccount({
        id: account.id,
        email: email.trim(),
        displayName: displayName.trim(),
        signature,
        imapHost: imapHost.trim(),
        imapPort: Number(imapPort) || 993,
        tls,
        smtpHost: smtpHost.trim(),
        smtpPort: Number(smtpPort) || 465,
        smtpTls,
        smtpPlain: smtpPlain && !smtpTls,
        password: password.trim() ? password : null,
      });
      await onSaved(updated);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      className="modal-mask"
      style={{ zIndex: 1300 }}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget && !saving) onClose();
      }}
    >
      <div className="modal">
        <div className="modal-head">
          <h3>编辑账号</h3>
          <button className="icon-btn" onClick={onClose} disabled={saving} title="关闭">
            ✕
          </button>
        </div>
        <div className="modal-body">
          <label className="field">
            <span>邮箱地址</span>
            <input
              type="email"
              value={email}
              onChange={(e) => setEmail(e.target.value)}
              disabled={saving}
            />
          </label>
          <label className="field">
            <span>显示名</span>
            <input
              type="text"
              placeholder="发件时展示的名字"
              value={displayName}
              onChange={(e) => setDisplayName(e.target.value)}
              disabled={saving}
            />
          </label>
          <label className="field">
            <span>账号签名（此账号专用；留空则使用 设置 → 签名 中的全局签名）</span>
            <textarea
              className="sig-input"
              rows={4}
              placeholder={"例如：\n张三\n销售部"}
              value={signature}
              onChange={(e) => setSignature(e.target.value)}
              disabled={saving}
            />
          </label>
          <label className="field">
            <span>
              {account.authKind === "oauth2"
                ? "新访问令牌（OAuth2 账号通常无需填写）"
                : "新密码 / 授权码（留空表示不修改）"}
            </span>
            <input
              type="password"
              autoComplete="new-password"
              placeholder={account.hasSecret ? "••••••••（已保存，留空不改）" : "未保存"}
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              disabled={saving}
            />
          </label>

          <details className="advanced" open={!imapHost || !smtpHost}>
            <summary>服务器配置（IMAP / SMTP）</summary>
            <div className="row">
              <label className="field grow">
                <span>IMAP 服务器</span>
                <input
                  type="text"
                  value={imapHost}
                  onChange={(e) => setImapHost(e.target.value)}
                  disabled={saving}
                />
              </label>
              <label className="field port">
                <span>端口</span>
                <input
                  type="number"
                  value={imapPort}
                  onChange={(e) => setImapPort(Number(e.target.value) || 993)}
                  disabled={saving}
                />
              </label>
            </div>
            <label className="check-line">
              <input
                type="checkbox"
                checked={tls}
                onChange={(e) => setTls(e.target.checked)}
                disabled={saving}
              />
              <span>IMAP 使用 TLS</span>
            </label>
            <div className="row">
              <label className="field grow">
                <span>SMTP 服务器</span>
                <input
                  type="text"
                  value={smtpHost}
                  onChange={(e) => setSmtpHost(e.target.value)}
                  disabled={saving}
                />
              </label>
              <label className="field port">
                <span>端口</span>
                <input
                  type="number"
                  value={smtpPort}
                  onChange={(e) => setSmtpPort(Number(e.target.value) || 465)}
                  disabled={saving}
                />
              </label>
            </div>
            <label className="check-line">
              <input
                type="checkbox"
                checked={smtpTls}
                onChange={(e) => {
                  setSmtpTls(e.target.checked);
                  if (e.target.checked) setSmtpPlain(false);
                }}
                disabled={saving}
              />
              <span>SMTP 使用 TLS（465 端口）</span>
            </label>
            <label className="check-line">
              <input
                type="checkbox"
                checked={smtpPlain}
                onChange={(e) => {
                  setSmtpPlain(e.target.checked);
                  if (e.target.checked) setSmtpTls(false);
                }}
                disabled={saving}
              />
              <span>SMTP 明文（无 TLS，仅本地测试 / 内网服务器）</span>
            </label>
          </details>

          {error && <div className="test-result fail">{error}</div>}

          <div className="modal-foot">
            <button className="btn" onClick={onClose} disabled={saving}>
              取消
            </button>
            <button className="btn btn-primary" onClick={() => void save()} disabled={saving}>
              {saving ? "保存中…" : "保存修改"}
            </button>
          </div>
        </div>
        <div className="modal-note">
          修改邮箱地址或服务器后，本地缓存的邮件不会丢失；下次同步将按新配置连接。密码 / 授权码用
          DPAPI 加密保存，留空不会覆盖已有凭据。
        </div>
      </div>
    </div>
  );
}
