import { useState } from "react";
import { api } from "./api";
import type { AttachmentPayload, AttachmentView } from "./types";
import { humanSize } from "./util";

/** 附件卡片：图片可预览，任意附件可下载（字节通过 get_attachment 从本地存储读取）。 */
export function AttachmentCard({
  threadId,
  messageIndex,
  att,
}: {
  threadId: number;
  messageIndex: number;
  att: AttachmentView;
}) {
  const [busy, setBusy] = useState(false);
  const [preview, setPreview] = useState<AttachmentPayload | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [savedPath, setSavedPath] = useState<string | null>(null);
  const name = att.filename ?? "未命名附件";
  const isImage = att.contentType.startsWith("image/");

  const fetchPayload = async (): Promise<AttachmentPayload | null> => {
    setBusy(true);
    setErr(null);
    try {
      return await api.getAttachment(threadId, messageIndex, att.index);
    } catch (e) {
      setErr(String(e));
      return null;
    } finally {
      setBusy(false);
    }
  };

  const togglePreview = async () => {
    if (preview) {
      setPreview(null);
      return;
    }
    const p = await fetchPayload();
    if (p) setPreview(p);
  };

  /** 另存为：弹出系统原生保存对话框，保存后显示实际路径 */
  const download = async () => {
    setBusy(true);
    setErr(null);
    setSavedPath(null);
    try {
      const path = await api.saveAttachment(messageIndex, att.index);
      if (path) setSavedPath(path);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="att-card">
      <div className="att-row">
        <span className="att-icon">{isImage ? "IMG" : "FILE"}</span>
        <div className="att-meta">
          <div className="att-name">{name}</div>
          <div className="att-sub">
            {att.contentType} · {humanSize(att.size)}
            {att.isInline ? " · 内嵌" : ""}
          </div>
        </div>
        <div className="att-actions">
          {isImage && (
            <button className="link-btn" onClick={togglePreview} disabled={busy}>
              {preview ? "收起" : "预览"}
            </button>
          )}
          <button className="link-btn" onClick={download} disabled={busy}>
            {busy ? "…" : "另存为"}
          </button>
        </div>
      </div>
      {savedPath && <div className="att-saved">已保存：{savedPath}</div>}
      {err && <div className="att-err">{err}</div>}
      {preview && (
        <div className="att-preview">
          <img src={`data:${preview.contentType};base64,${preview.base64}`} alt={name} />
        </div>
      )}
    </div>
  );
}
