import { useEffect, useRef, useState } from "react";
import { api } from "./api";
import type { AccountInfo, ComposePrefill, DraftView, SendResult } from "./types";
import { fileToBase64, humanSize, splitAddrs } from "./util";

interface AttachmentDraft {
  filename: string;
  contentType: string;
  size: number;
  base64: string;
}

interface Props {
  open: boolean;
  prefill: ComposePrefill | null;
  replyTo: number | null;
  draft: DraftView | null;
  /** 全部账号（发件账号下拉切换用） */
  accounts: AccountInfo[];
  /** 当前激活账号（默认发件人） */
  activeAccount: AccountInfo | null;
  /** 设置里的全局签名（账号未单独设置签名时使用） */
  globalSignature: string;
  /** 外部带入的初始正文（如从就地回复「展开完整编辑器」传来）；null 表示按签名模板初始化 */
  initialBody?: string | null;
  onClose: () => void;
  onSent: (res: SendResult) => void;
  /** 草稿保存/删除后通知父组件刷新草稿列表 */
  onDraftChanged: () => void;
}

const KIND_TITLE: Record<string, string> = {
  new: "写邮件",
  reply: "回复",
  replyAll: "回复全部",
  forward: "转发",
};

function approxBase64Bytes(b64: string): number {
  const clean = b64.replace(/\s/g, "");
  const pad = clean.endsWith("==") ? 2 : clean.endsWith("=") ? 1 : 0;
  return Math.max(0, Math.floor((clean.length * 3) / 4) - pad);
}

function signatureFor(acc: AccountInfo | null | undefined, globalSignature: string): string {
  const own = acc?.signature?.trim();
  return own ? acc!.signature : globalSignature;
}

function accountLabel(a: AccountInfo): string {
  return a.displayName?.trim() ? `${a.displayName.trim()} <${a.email}>` : a.email;
}

export function ComposeModal({
  open,
  prefill,
  replyTo,
  draft,
  accounts,
  activeAccount,
  globalSignature,
  initialBody,
  onClose,
  onSent,
  onDraftChanged,
}: Props) {
  const [draftId, setDraftId] = useState<number | null>(null);
  const [fromId, setFromId] = useState<number | null>(null);
  const [kind, setKind] = useState("new");
  const [to, setTo] = useState("");
  const [cc, setCc] = useState("");
  const [bcc, setBcc] = useState("");
  const [showBcc, setShowBcc] = useState(false);
  const [subject, setSubject] = useState("");
  const [body, setBody] = useState("");
  const [attachments, setAttachments] = useState<AttachmentDraft[]>([]);
  const [showQuote, setShowQuote] = useState(false);
  const [sending, setSending] = useState(false);
  /** 发送倒计时（秒）：>0 时处于「撤销发送」窗口，归零后真正发送；null 表示未进入倒计时 */
  const [pendingSend, setPendingSend] = useState<number | null>(null);
  const sendingRef = useRef(false);
  const composerBusy = sending || pendingSend !== null;
  const [saving, setSaving] = useState(false);
  const [savedNote, setSavedNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** 打开撰写窗时的内容快照：只有用户改过内容才触发自动保存（避免打开回复窗就生成草稿） */
  const baselineRef = useRef<string>("");
  const fileRef = useRef<HTMLInputElement | null>(null);

  const fromAccount =
    accounts.find((a) => a.id === fromId) ?? activeAccount ?? accounts[0] ?? null;

  useEffect(() => {
    if (!open) return;
    setError(null);
    setSending(false);
    sendingRef.current = false;
    setPendingSend(null);
    setSaving(false);
    setSavedNote(null);
    setShowQuote(false);
    setFromId(activeAccount?.id ?? accounts[0]?.id ?? null);
    if (draft) {
      setDraftId(draft.id);
      setKind(draft.kind);
      setTo(draft.to.join(", "));
      setCc(draft.cc.join(", "));
      setBcc(draft.bcc.join(", "));
      setShowBcc(draft.bcc.length > 0);
      setSubject(draft.subject);
      setBody(draft.body);
      const draftsAtts = draft.attachments.map((a) => ({
        filename: a.filename,
        contentType: a.contentType,
        size: approxBase64Bytes(a.base64),
        base64: a.base64,
      }));
      setAttachments(draftsAtts);
      baselineRef.current = JSON.stringify({
        to: draft.to.join(", "),
        cc: draft.cc.join(", "),
        bcc: draft.bcc.join(", "),
        subject: draft.subject,
        body: draft.body,
        atts: draftsAtts.map((a) => [a.filename, a.base64.length]),
      });
      return;
    }
    setDraftId(null);
    const k = prefill?.kind ?? "new";
    const toV = (prefill?.to ?? []).join(", ");
    const ccV = (prefill?.cc ?? []).join(", ");
    const subjectV = prefill?.subject ?? "";
    // 新写 / 回复 / 回复全部：自动带入签名（转发不带）；就地回复带入的正文优先
    const sig = signatureFor(activeAccount ?? accounts[0] ?? null, globalSignature);
    const bodyV =
      initialBody != null ? initialBody : sig && k !== "forward" ? sig : "";
    const attV = (prefill?.attachments ?? []).map((a) => ({
      filename: a.filename,
      contentType: a.contentType,
      size: approxBase64Bytes(a.base64),
      base64: a.base64,
    }));
    setKind(k);
    setTo(toV);
    setCc(ccV);
    setBcc("");
    setShowBcc(false);
    setSubject(subjectV);
    setBody(bodyV);
    setAttachments(attV);
    baselineRef.current = JSON.stringify({
      to: toV,
      cc: ccV,
      bcc: "",
      subject: subjectV,
      body: bodyV,
      atts: attV.map((a) => [a.filename, a.base64.length]),
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, prefill, draft, initialBody, activeAccount?.id]);

  // 草稿自动保存：内容相对打开时发生变化后，停止输入 2 秒静默保存
  useEffect(() => {
    if (!open || composerBusy || saving || !fromAccount) return;
    const snap = JSON.stringify({
      to,
      cc,
      bcc,
      subject,
      body,
      atts: attachments.map((a) => [a.filename, a.base64.length]),
    });
    if (snap === baselineRef.current) return;
    const hasContent = !!(to.trim() || cc.trim() || bcc.trim() || subject.trim() || body.trim() || attachments.length);
    if (!hasContent) return;
    const timer = window.setTimeout(async () => {
      try {
        const view = await api.saveDraft({
          id: draftId,
          kind,
          replyTo: draft ? draft.replyTo : replyTo,
          to: splitAddrs(to),
          cc: splitAddrs(cc),
          bcc: splitAddrs(bcc),
          subject,
          body,
          attachments: attachments.map((a) => ({
            filename: a.filename,
            contentType: a.contentType,
            base64: a.base64,
          })),
        });
        setDraftId(view.id);
        setSavedNote(`草稿已自动保存（${new Date().toLocaleTimeString()}）`);
        onDraftChanged();
      } catch {
        // 自动保存失败不打断输入；关闭时会再次尝试保存并提示错误
      }
    }, 2000);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, to, cc, bcc, subject, body, attachments, sending, saving, fromAccount?.id, kind]);

  const addFiles = async (files: FileList | null) => {
    if (!files || files.length === 0) return;
    setError(null);
    setSavedNote(null);
    const next: AttachmentDraft[] = [];
    for (const f of Array.from(files)) {
      try {
        const b64 = await fileToBase64(f);
        next.push({ filename: f.name, contentType: f.type || "", size: f.size, base64: b64 });
      } catch (e) {
        setError(`读取附件 ${f.name} 失败：${String(e)}`);
      }
    }
    if (next.length) setAttachments((prev) => [...prev, ...next]);
    if (fileRef.current) fileRef.current.value = "";
  };

  const persistDraft = async (okNote: string) => {
    if (!fromAccount) {
      throw new Error("当前没有可用的发件账号");
    }
    const view = await api.saveDraft({
      id: draftId,
      kind,
      replyTo: draft ? draft.replyTo : replyTo,
      to: splitAddrs(to),
      cc: splitAddrs(cc),
      bcc: splitAddrs(bcc),
      subject,
      body,
      attachments: attachments.map((a) => ({
        filename: a.filename,
        contentType: a.contentType,
        base64: a.base64,
      })),
    });
    setDraftId(view.id);
    setSavedNote(okNote);
    onDraftChanged();
    return view;
  };

  const saveDraft = async () => {
    if (saving || composerBusy) return;
    if (!fromAccount) {
      setError("当前没有可用的发件账号");
      return;
    }
    setError(null);
    setSaving(true);
    try {
      await persistDraft(`草稿已保存（${new Date().toLocaleTimeString()}）`);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  /**
   * 关闭撰写窗：若相对打开时有改动且非空，先把草稿立即保存（不再等 2 秒防抖）再关闭；
   * 保存失败则留在弹窗并提示，避免无提示丢内容。显式放弃请用「删除草稿」。
   */
  const requestClose = async () => {
    if (composerBusy || saving) return;
    const snap = JSON.stringify({
      to,
      cc,
      bcc,
      subject,
      body,
      atts: attachments.map((a) => [a.filename, a.base64.length]),
    });
    const hasContent = !!(to.trim() || cc.trim() || bcc.trim() || subject.trim() || body.trim() || attachments.length);
    if (snap === baselineRef.current || !hasContent || !fromAccount) {
      onClose();
      return;
    }
    setError(null);
    setSaving(true);
    try {
      await persistDraft("草稿已保存");
      onClose();
    } catch (e) {
      setError(`草稿保存失败，先别关闭：${String(e)}`);
      setSaving(false);
    }
  };

  const discardDraft = async () => {
    if (composerBusy || saving) return;
    if (draftId != null) {
      if (!window.confirm("删除此草稿？")) return;
      try {
        await api.deleteDraft(draftId);
        onDraftChanged();
      } catch (e) {
        setError(String(e));
        return;
      }
    }
    onClose();
  };

  const performSend = async () => {
    if (sendingRef.current) return;
    setError(null);
    setSavedNote(null);
    const toList = splitAddrs(to);
    const ccList = splitAddrs(cc);
    const bccList = splitAddrs(bcc);
    if (toList.length === 0) {
      setError("请至少填写一个收件人");
      return;
    }
    if (!fromAccount) {
      setError("当前没有可用的发件账号");
      return;
    }
    sendingRef.current = true;
    setSending(true);
    try {
      const res = await api.sendMessage({
        accountId: fromAccount.id,
        kind,
        to: toList,
        cc: ccList,
        bcc: bccList,
        subject,
        body,
        replyTo: draft ? draft.replyTo : replyTo,
        attachments: attachments.map((a) => ({
          filename: a.filename,
          contentType: a.contentType,
          base64: a.base64,
        })),
        draftId,
      });
      onSent(res);
    } catch (e) {
      setError(String(e));
    } finally {
      sendingRef.current = false;
      setSending(false);
    }
  };

  // 撤销发送倒计时：5 秒内可点「撤销发送」返回编辑，或「立即发送」跳过等待
  useEffect(() => {
    if (!open || pendingSend === null) return;
    if (pendingSend <= 0) {
      setPendingSend(null);
      void performSend();
      return;
    }
    const timer = window.setTimeout(() => {
      setPendingSend((v) => (v === null ? null : v - 1));
    }, 1000);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingSend, open]);

  const requestSend = () => {
    if (sending || pendingSend !== null) return;
    setError(null);
    setSavedNote(null);
    if (splitAddrs(to).length === 0) {
      setError("请至少填写一个收件人");
      return;
    }
    if (!fromAccount) {
      setError("当前没有可用的发件账号");
      return;
    }
    setPendingSend(5);
  };

  /** 切换发件账号：仅当正文仍是原账号签名模板（或空）时同步替换签名，用户已编辑的正文不动 */
  const changeFrom = (id: number) => {
    if (composerBusy || saving) return;
    const prev = fromAccount;
    const next = accounts.find((a) => a.id === id) ?? null;
    if (!next || next.id === prev?.id) return;
    if (kind !== "forward") {
      const prevSig = signatureFor(prev, globalSignature);
      const nextSig = signatureFor(next, globalSignature);
      setBody((cur) => (cur === prevSig || cur === "" ? nextSig : cur));
    }
    setFromId(next.id);
  };

  if (!open) return null;

  return (
    <div
      className="modal-mask"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) void requestClose();
      }}
    >
      <div className="modal wide">
        <div className="modal-head">
          <h3>
            {KIND_TITLE[kind] ?? "写邮件"}
            {draftId != null && <span className="draft-pill">草稿</span>}
          </h3>
          <button
            className="icon-btn"
            onClick={() => void requestClose()}
            disabled={composerBusy || saving}
            title="关闭（未保存的修改会先存为草稿）"
          >
            ✕
          </button>
        </div>
        <div className="modal-body">
          {pendingSend !== null && (
            <div className="send-undo-bar" role="status" aria-live="polite">
              <span className="send-undo-text">
                {pendingSend > 0
                  ? `邮件将在 ${pendingSend} 秒后发送…`
                  : "正在发送…"}
              </span>
              <div className="send-undo-actions">
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    setPendingSend(null);
                    setSavedNote("已撤销发送，可继续编辑。");
                  }}
                >
                  撤销发送
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  onClick={() => {
                    setPendingSend(null);
                    sendingRef.current = false;
                    void performSend();
                  }}
                >
                  立即发送
                </button>
              </div>
            </div>
          )}
          <div className="compose-from">
            <label className="compose-from-label" htmlFor="compose-from-select">
              发件人
            </label>
            <select
              id="compose-from-select"
              className="select-input from-select"
              value={fromAccount?.id ?? ""}
              onChange={(e) => changeFrom(Number(e.target.value))}
              disabled={composerBusy || saving || accounts.length <= 1}
              title={
                accounts.length > 1
                  ? "切换发件账号（邮件将保存到该账号的「已发送」）"
                  : "在 设置 → 账号管理 可添加更多账号"
              }
            >
              {accounts.length === 0 && <option value="">—</option>}
              {accounts.map((a) => (
                <option key={a.id} value={a.id}>
                  {accountLabel(a)}
                </option>
              ))}
            </select>
            {fromAccount?.demo && <span className="muted small">演示账号（本地 mock SMTP）</span>}
          </div>

          <label className="field">
            <span>收件人（多个用逗号分隔）</span>
            <input
              value={to}
              onChange={(e) => setTo(e.target.value)}
              placeholder="输入收件人邮箱地址"
              disabled={composerBusy}
            />
          </label>

          <label className="field">
            <span>抄送（可选）</span>
            <input
              value={cc}
              onChange={(e) => setCc(e.target.value)}
              placeholder="输入抄送邮箱地址"
              disabled={composerBusy}
            />
          </label>

          {showBcc ? (
            <label className="field">
              <span>密送（可选）</span>
              <input
                value={bcc}
                onChange={(e) => setBcc(e.target.value)}
                placeholder="输入密送邮箱地址"
                disabled={composerBusy}
              />
            </label>
          ) : (
            <button type="button" className="link-btn bcc-toggle" onClick={() => setShowBcc(true)}>
              ＋ 添加密送
            </button>
          )}

          <label className="field">
            <span>主题</span>
            <input
              value={subject}
              onChange={(e) => setSubject(e.target.value)}
              placeholder="输入邮件主题"
              disabled={composerBusy}
            />
          </label>

          <label className="field">
            <span>正文</span>
            <textarea
              className="compose-body"
              rows={8}
              value={body}
              onChange={(e) => setBody(e.target.value)}
              placeholder="写点什么…"
              disabled={composerBusy}
              autoFocus
            />
          </label>

          {prefill?.quotedText && (
            <div className="compose-quote">
              <button
                type="button"
                className="link-btn"
                onClick={() => setShowQuote((v) => !v)}
              >
                {showQuote
                  ? "收起引用原文"
                  : `将附带引用原文（${prefill.originalFrom || "原邮件"}${
                      prefill.originalDate
                        ? " · " + prefill.originalDate.slice(0, 16).replace("T", " ")
                        : ""
                    }）`}
              </button>
              {showQuote && <pre className="raw-pre quote-pre">{prefill.quotedText}</pre>}
            </div>
          )}

          <div className="compose-att">
            <div className="compose-att-head">
              <span>附件</span>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => fileRef.current?.click()}
                disabled={composerBusy}
              >
                ＋ 添加文件
              </button>
              <input
                ref={fileRef}
                type="file"
                multiple
                hidden
                onChange={(e) => addFiles(e.target.files)}
              />
            </div>
            {attachments.length > 0 && (
              <ul className="chip-list">
                {attachments.map((a, i) => (
                  <li className="chip" key={`${a.filename}-${i}`}>
                    <span className="chip-name">{a.filename}</span>
                    <span className="muted small">{humanSize(a.size)}</span>
                    <button
                      type="button"
                      className="chip-x"
                      title="移除附件"
                      onClick={() => setAttachments((prev) => prev.filter((_, j) => j !== i))}
                      disabled={composerBusy}
                    >
                      ✕
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </div>

          {sending && <div className="test-result pending">正在通过 SMTP 发送…</div>}
          {saving && <div className="test-result pending">正在保存草稿…</div>}
          {savedNote && <div className="test-result ok">{savedNote}</div>}
          {error && <div className="test-result fail">{error}</div>}

          <div className="modal-foot compose-foot">
            <div className="compose-foot-left">
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void saveDraft()}
                disabled={composerBusy || saving}
                title="保存到本地草稿箱，稍后可继续撰写"
              >
                {saving ? "保存中…" : "保存草稿"}
              </button>
              {draftId != null && (
                <button
                  type="button"
                  className="btn btn-sm btn-danger"
                  onClick={() => void discardDraft()}
                  disabled={composerBusy || saving}
                  title="删除此草稿并关闭（不保留修改）"
                >
                  删除草稿
                </button>
              )}
            </div>
            <div className="compose-foot-right">
              <button
                className="btn"
                onClick={() => void requestClose()}
                disabled={composerBusy || saving}
                title="关闭（未保存的修改会先存为草稿）"
              >
                取消
              </button>
              <button className="btn btn-primary" onClick={requestSend} disabled={composerBusy || saving}>
                {sending ? "发送中…" : pendingSend !== null ? "等待发送…" : "发送"}
              </button>
            </div>
          </div>
          <div className="modal-note">
            {fromAccount?.demo
              ? "演示账号：发送走本地 mock SMTP。请先启动 tools/mock-smtp-server.py，否则会提示连接失败。草稿保存在本地 SQLite，发送成功后自动移除。"
              : "发送成功后邮件保存到本地「已发送」并归入对应对话；关闭撰写窗时未保存的修改会自动存为草稿；凭据由 DPAPI 加密保存在本地。"}
          </div>
        </div>
      </div>
    </div>
  );
}
