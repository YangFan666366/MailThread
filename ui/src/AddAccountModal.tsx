import { useEffect, useRef, useState } from "react";
import { api } from "./api";
import type { AccountInfo, ProviderInfo } from "./types";

interface Props {
  open: boolean;
  onClose: () => void;
  onAdded: (acc: AccountInfo, msg: string) => void;
}

type AuthMode = "password" | "oauth2";

export function AddAccountModal({ open, onClose, onAdded }: Props) {
  const [authMode, setAuthMode] = useState<AuthMode>("password");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [provider, setProvider] = useState<ProviderInfo | null>(null);
  const [host, setHost] = useState("");
  const [port, setPort] = useState(993);
  const [tls, setTls] = useState(true);
  const [detecting, setDetecting] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const hostEdited = useRef(false);
  const timer = useRef<number | null>(null);

  // OAuth2
  const [authEndpoint, setAuthEndpoint] = useState("");
  const [tokenEndpoint, setTokenEndpoint] = useState("");
  const [scopes, setScopes] = useState("");
  const [extraParams, setExtraParams] = useState("");
  const [clientId, setClientId] = useState("");
  const [clientSecret, setClientSecret] = useState("");
  const [oauthBusy, setOauthBusy] = useState(false);
  const [oauthStage, setOauthStage] = useState<string | null>(null);
  const [oauthError, setOauthError] = useState<string | null>(null);
  const [authUrl, setAuthUrl] = useState<string | null>(null);
  const endpointsEdited = useRef(false);
  const pollTimer = useRef<number | null>(null);

  const stopPolling = () => {
    if (pollTimer.current !== null) {
      window.clearInterval(pollTimer.current);
      pollTimer.current = null;
    }
  };

  // 关闭时清理：停止轮询并复位 OAuth 状态
  useEffect(() => {
    if (!open) {
      stopPolling();
      setOauthBusy(false);
      setOauthStage(null);
      setAuthUrl(null);
      setOauthError(null);
      setError(null);
    }
  }, [open]);

  // 邮箱地址变化时自动识别服务商（防抖）
  useEffect(() => {
    if (timer.current !== null) window.clearTimeout(timer.current);
    const addr = email.trim();
    if (!addr.includes("@") || addr.endsWith("@")) {
      setProvider(null);
      return;
    }
    timer.current = window.setTimeout(async () => {
      setDetecting(true);
      try {
        const p = await api.detectProvider(addr);
        setProvider(p);
        if (!hostEdited.current) {
          setHost(p.imapHost);
          setPort(p.imapPort);
          setTls(p.tls);
        }
        if (!endpointsEdited.current) {
          setAuthEndpoint(p.oauthAuthEndpoint);
          setTokenEndpoint(p.oauthTokenEndpoint);
          setScopes(p.oauthScopes);
          setExtraParams(p.oauthExtraParams);
        }
      } catch {
        setProvider(null);
      } finally {
        setDetecting(false);
      }
    }, 350);
    return () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    };
  }, [email]);

  if (!open) return null;

  const resetAll = () => {
    setEmail("");
    setPassword("");
    setDisplayName("");
    setClientId("");
    setClientSecret("");
    setAuthMode("password");
    hostEdited.current = false;
    endpointsEdited.current = false;
    setProvider(null);
    setOauthError(null);
    setOauthStage(null);
    setAuthUrl(null);
    setError(null);
  };

  const submitPassword = async (e: React.FormEvent) => {
    e.preventDefault();
    if (authMode !== "password") return;
    setError(null);
    if (!email.trim() || !password) {
      setError("请填写邮箱地址和密码 / 授权码");
      return;
    }
    setSubmitting(true);
    try {
      const acc = await api.addAccount({
        email: email.trim(),
        password,
        displayName: displayName.trim() || undefined,
        imapHost: host.trim() || undefined,
        imapPort: port,
        tls,
      });
      resetAll();
      onAdded(
        acc,
        `连接成功：读取 ${acc.messageCount} 封邮件，归并 ${acc.threadCount} 个对话（凭据已加密保存到本地）`
      );
    } catch (err) {
      setError(String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const startOAuth = async () => {
    setOauthError(null);
    setError(null);
    if (!email.trim().includes("@")) {
      setOauthError("请先填写邮箱地址");
      return;
    }
    if (!authEndpoint.trim() || !tokenEndpoint.trim() || !clientId.trim()) {
      setOauthError("请填写授权端点、Token 端点与 Client ID");
      return;
    }
    stopPolling();
    setOauthBusy(true);
    setAuthUrl(null);
    setOauthStage("正在启动本地回调端口并打开浏览器…");
    try {
      const started = await api.oauthStart({
        authEndpoint: authEndpoint.trim(),
        tokenEndpoint: tokenEndpoint.trim(),
        clientId: clientId.trim(),
        clientSecret: clientSecret.trim() || null,
        scopes: scopes.trim(),
        extraParams: extraParams.trim() || null,
      });
      const flowState = started.state;
      setAuthUrl(started.authUrl);
      setOauthStage(
        "已打开系统浏览器进行授权。若未自动打开，请复制下方授权链接到浏览器访问；回调完成后会自动继续。"
      );
      const startedAt = Date.now();
      const poll = async () => {
        if (Date.now() - startedAt > 180_000) {
          stopPolling();
          setOauthBusy(false);
          setOauthStage(null);
          setOauthError("等待浏览器授权超时（180 秒），请重试");
          return;
        }
        try {
          const r = await api.oauthPoll(flowState);
          if (r.status === "ready") {
            stopPolling();
            setOauthStage("已收到授权回调，正在换取令牌并通过 XOAUTH2 连接 IMAP…");
            const tokens = await api.oauthComplete(flowState);
            const acc = await api.addAccountOAuth({
              email: email.trim(),
              displayName: displayName.trim() || null,
              tokens: {
                accessToken: tokens.accessToken,
                refreshToken: tokens.refreshToken ?? null,
                expiresAt: tokens.expiresAt ?? null,
                tokenEndpoint: tokenEndpoint.trim(),
                clientId: clientId.trim(),
                clientSecret: clientSecret.trim() || null,
              },
              imapHost: host.trim() || null,
              imapPort: port || null,
              tls,
            });
            setOauthBusy(false);
            setOauthStage(null);
            setAuthUrl(null);
            resetAll();
            onAdded(
              acc,
              `OAuth2 授权成功：读取 ${acc.messageCount} 封邮件，归并 ${acc.threadCount} 个对话（令牌已加密保存）`
            );
          } else if (r.status === "error") {
            stopPolling();
            setOauthBusy(false);
            setOauthStage(null);
            setOauthError(r.error ?? "授权失败");
          }
        } catch (e) {
          stopPolling();
          setOauthBusy(false);
          setOauthStage(null);
          setOauthError(String(e));
        }
      };
      pollTimer.current = window.setInterval(() => {
        void poll();
      }, 800);
      void poll();
    } catch (e) {
      stopPolling();
      setOauthBusy(false);
      setOauthStage(null);
      setOauthError(String(e));
    }
  };

  const cancelOAuth = () => {
    stopPolling();
    setOauthBusy(false);
    setOauthStage(null);
    setAuthUrl(null);
    setOauthStage("已取消等待");
  };

  const copyAuthUrl = async () => {
    if (!authUrl) return;
    try {
      await navigator.clipboard.writeText(authUrl);
      setOauthStage("授权链接已复制到剪贴板，请粘贴到浏览器地址栏访问。");
    } catch {
      setOauthStage("复制失败，请手动选中链接复制。");
    }
  };

  return (
    <div
      className="modal-mask"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget && !submitting && !oauthBusy) onClose();
      }}
    >
      <div className="modal">
        <div className="modal-head">
          <h3>添加邮箱账号</h3>
          <button
            className="icon-btn"
            onClick={onClose}
            disabled={submitting || oauthBusy}
            title="关闭"
          >
            ✕
          </button>
        </div>
        <form className="modal-body" onSubmit={submitPassword}>
          <div className="tabs">
            <button
              type="button"
              className={`tab ${authMode === "password" ? "active" : ""}`}
              onClick={() => {
                setAuthMode("password");
                setOauthError(null);
              }}
              disabled={submitting || oauthBusy}
            >
              密码 / 授权码
            </button>
            <button
              type="button"
              className={`tab ${authMode === "oauth2" ? "active" : ""}`}
              onClick={() => {
                setAuthMode("oauth2");
                setError(null);
              }}
              disabled={submitting || oauthBusy}
            >
              OAuth2
            </button>
          </div>

          <label className="field">
            <span>邮箱地址</span>
            <input
              autoFocus
              type="email"
              placeholder="you@example.com"
              value={email}
              onChange={(e) => setEmail(e.target.value)}
              disabled={submitting || oauthBusy}
            />
          </label>

          <div className="provider-line">
            {detecting && <span className="muted">正在识别服务商…</span>}
            {!detecting && provider && (
              <span className="provider-badge">
                自动识别：{provider.provider}
                <span className="muted">
                  （IMAP {provider.imapHost}:{provider.imapPort} · SMTP{" "}
                  {provider.smtpHost || "—"}:{provider.smtpPort}）
                </span>
                {authMode === "oauth2" && !provider.oauthSupported && (
                  <span className="muted"> · 无预置 OAuth2，请手动填写下方端点</span>
                )}
              </span>
            )}
            {!detecting && !provider && email.includes("@") && (
              <span className="muted">未识别到常见服务商，请手动填写服务器</span>
            )}
          </div>

          {authMode === "password" ? (
            <label className="field">
              <span>密码 / 授权码</span>
              <input
                type="password"
                placeholder="QQ/163 等邮箱请填授权码"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                disabled={submitting}
              />
            </label>
          ) : (
            <>
              <div className="oauth-note">
                OAuth2：授权码 + PKCE；浏览器授权后在本机回环地址接收回调，随后以 XOAUTH2 登录
                IMAP / SMTP。Gmail / Outlook 会自动填入端点，但仍需你提供自己注册的 Client ID。
              </div>
              <details className="advanced" open>
                <summary>OAuth2 授权配置</summary>
                <label className="field">
                  <span>授权端点（Authorization endpoint）</span>
                  <input
                    type="text"
                    placeholder="https://accounts.google.com/o/oauth2/v2/auth"
                    value={authEndpoint}
                    onChange={(e) => {
                      endpointsEdited.current = true;
                      setAuthEndpoint(e.target.value);
                    }}
                    disabled={oauthBusy}
                  />
                </label>
                <label className="field">
                  <span>Token 端点</span>
                  <input
                    type="text"
                    placeholder="https://oauth2.googleapis.com/token"
                    value={tokenEndpoint}
                    onChange={(e) => {
                      endpointsEdited.current = true;
                      setTokenEndpoint(e.target.value);
                    }}
                    disabled={oauthBusy}
                  />
                </label>
                <label className="field">
                  <span>Scopes（空格分隔）</span>
                  <input
                    type="text"
                    placeholder="https://mail.google.com/ email"
                    value={scopes}
                    onChange={(e) => {
                      endpointsEdited.current = true;
                      setScopes(e.target.value);
                    }}
                    disabled={oauthBusy}
                  />
                </label>
                <label className="field">
                  <span>附加授权参数（可选，a=b&amp;c=d）</span>
                  <input
                    type="text"
                    placeholder="access_type=offline&prompt=consent"
                    value={extraParams}
                    onChange={(e) => {
                      endpointsEdited.current = true;
                      setExtraParams(e.target.value);
                    }}
                    disabled={oauthBusy}
                  />
                </label>
                <label className="field">
                  <span>Client ID</span>
                  <input
                    type="text"
                    placeholder="你的 OAuth2 应用 Client ID"
                    value={clientId}
                    onChange={(e) => setClientId(e.target.value)}
                    disabled={oauthBusy}
                  />
                </label>
                <label className="field">
                  <span>Client Secret（可选；公开桌面客户端一般不需要）</span>
                  <input
                    type="password"
                    value={clientSecret}
                    onChange={(e) => setClientSecret(e.target.value)}
                    disabled={oauthBusy}
                  />
                </label>
              </details>
            </>
          )}

          <label className="field">
            <span>显示名称（可选）</span>
            <input
              type="text"
              placeholder="默认取邮箱前缀"
              value={displayName}
              onChange={(e) => setDisplayName(e.target.value)}
              disabled={submitting || oauthBusy}
            />
          </label>

          <details className="advanced">
            <summary>
              {authMode === "password"
                ? "IMAP 服务器（自定义 / 已自动填充）"
                : "IMAP 服务器（XOAUTH2 连接用）"}
            </summary>
            <div className="row">
              <label className="field grow">
                <span>服务器</span>
                <input
                  type="text"
                  placeholder="imap.example.com"
                  value={host}
                  onChange={(e) => {
                    hostEdited.current = true;
                    setHost(e.target.value);
                  }}
                  disabled={submitting || oauthBusy}
                />
              </label>
              <label className="field port">
                <span>端口</span>
                <input
                  type="number"
                  value={port}
                  onChange={(e) => {
                    hostEdited.current = true;
                    setPort(Number(e.target.value) || 993);
                  }}
                  disabled={submitting || oauthBusy}
                />
              </label>
            </div>
            <label className="check-line">
              <input
                type="checkbox"
                checked={tls}
                onChange={(e) => {
                  hostEdited.current = true;
                  setTls(e.target.checked);
                }}
                disabled={submitting || oauthBusy}
              />
              <span>使用 TLS（推荐；993 端口）</span>
            </label>
          </details>

          {authMode === "oauth2" && (
            <>
              {oauthStage && <div className="test-result pending">{oauthStage}</div>}
              {authUrl && (
                <div className="oauth-url-box">
                  <code className="oauth-url">{authUrl}</code>
                  <div className="oauth-url-actions">
                    <button type="button" className="btn btn-sm" onClick={copyAuthUrl}>
                      复制链接
                    </button>
                    {oauthBusy && (
                      <button type="button" className="btn btn-sm" onClick={cancelOAuth}>
                        取消等待
                      </button>
                    )}
                  </div>
                </div>
              )}
              {oauthError && <div className="test-result fail">{oauthError}</div>}
            </>
          )}

          {authMode === "password" && submitting && (
            <div className="test-result pending">
              正在连接 {host || "IMAP 服务器"}:{port} 并拉取最近邮件…
            </div>
          )}
          {authMode === "password" && error && (
            <div className="test-result fail">连接失败：{error}</div>
          )}

          <div className="modal-foot">
            <button
              type="button"
              className="btn"
              onClick={onClose}
              disabled={submitting || oauthBusy}
            >
              取消
            </button>
            {authMode === "password" ? (
              <button type="submit" className="btn btn-primary" disabled={submitting}>
                {submitting ? "连接中…" : "测试连接并添加"}
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                onClick={startOAuth}
                disabled={oauthBusy}
              >
                {oauthBusy ? "等待浏览器授权…" : "浏览器授权并连接"}
              </button>
            )}
          </div>
          <div className="modal-note">
            密码 / 授权码与 OAuth2 令牌均由 Windows DPAPI 加密后保存在本地 SQLite；OAuth2
            采用授权码 + PKCE + 本地回环回调。
          </div>
        </form>
      </div>
    </div>
  );
}
