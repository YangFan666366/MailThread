import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api } from "./api";
import type { MessageView, ThreadDetail } from "./types";
import { AttachmentCard } from "./AttachmentCard";
import { applyNightSoften, avatarFor, fmtFullTime, hashColor, senderInAllowlist, senderWarning } from "./util";
import { useMessageTranslation } from "./useTranslation";
import { TranslationPanel } from "./TranslationPanel";

export type ReplyKind = "reply" | "replyAll" | "forward";

const FOLDER_LABEL: Record<string, string> = {
  Sent: "已发送",
  Archive: "归档",
  Trash: "垃圾箱",
  Drafts: "草稿",
};

const FRAME_MIN_H = 120;
const FRAME_MAX_H = 520;
const FRAME_FALLBACK_H = 240;
/** 就地回复输入框高度：最小 2 行；未手动拖动时随内容自动增高，最高 160px（超出框内滚动） */
const INLINE_MIN_H = 46;
const INLINE_AUTO_MAX_H = 160;
const SECURITY_NOTE =
  "HTML 正文经白名单清洗（去除脚本与危险链接），在无同源权限的沙箱 iframe 中渲染；远程图片默认不加载。";

function MessageBubble({
  threadId,
  msg,
  onReply,
  remoteImages,
  remoteAllowSenders,
  onAllowSender,
  translateEnabled,
  nightSoften,
  htmlMode,
  onHtmlModeChange,
  onShowOriginalChange,
}: {
  threadId: number;
  msg: MessageView;
  onReply: (kind: ReplyKind, msg: MessageView) => void;
  remoteImages: string;
  remoteAllowSenders: string[];
  onAllowSender: (address: string) => void;
  translateEnabled: boolean;
  nightSoften: boolean;
  htmlMode: boolean;
  onHtmlModeChange: (index: number, showHtml: boolean) => void;
  onShowOriginalChange: (index: number, showingOriginal: boolean) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const tr = useMessageTranslation(msg.index, translateEnabled);
  const hasHtml = !!msg.htmlBlocked;
  const defaultAllowRemote =
    remoteImages === "allow" || senderInAllowlist(msg.fromAddress, remoteAllowSenders);
  const [loadRemote, setLoadRemote] = useState(defaultAllowRemote);
  const [fullOpen, setFullOpen] = useState(false);
  const [frameH, setFrameH] = useState(FRAME_FALLBACK_H);
  const frameRef = useRef<HTMLIFrameElement | null>(null);
  const lightFrameRef = useRef<HTMLIFrameElement | null>(null);
  useEffect(() => {
    setFullOpen(false);
    setExpanded(false);
  }, [msg.index]);
  useEffect(() => {
    setLoadRemote(defaultAllowRemote);
  }, [msg.index, defaultAllowRemote]);
  useEffect(() => {
    setFrameH(FRAME_FALLBACK_H);
  }, [msg.index, loadRemote]);

  // 接收气泡 / 全屏层 iframe 内固定脚本的消息（只接受本组件两个 iframe 发来的）：
  // - height：气泡内容高度，夹取到 [120, 520]px 用于自适应
  // - expand：用户在气泡正文里单击（非链接/按钮/滚动条/选中文字），打开全屏阅读层
  // - escape：焦点在 iframe 内时按 Esc，关闭全屏阅读层
  useEffect(() => {
    if (!hasHtml) return;
    const onMsg = (e: MessageEvent) => {
      const d = e.data as { source?: string; type?: string; height?: unknown } | null;
      if (!d || typeof d !== "object" || d.source !== "mailthread-frame") return;
      const fromBubble = !!frameRef.current && e.source === frameRef.current.contentWindow;
      const fromLight = !!lightFrameRef.current && e.source === lightFrameRef.current.contentWindow;
      if (!fromBubble && !fromLight) return;
      if (d.type === "escape") {
        setFullOpen(false);
        return;
      }
      if (d.type === "expand") {
        if (fromBubble) setFullOpen(true);
        return;
      }
      if (d.type !== "height" || !fromBubble) return;
      const h = Number(d.height);
      if (!Number.isFinite(h)) return;
      setFrameH(Math.min(FRAME_MAX_H, Math.max(FRAME_MIN_H, Math.ceil(h) + 3)));
    };
    window.addEventListener("message", onMsg);
    return () => window.removeEventListener("message", onMsg);
  }, [hasHtml]);

  useEffect(() => {
    if (!fullOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setFullOpen(false);
    };
    window.addEventListener("keydown", onKey);
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      window.removeEventListener("keydown", onKey);
      document.body.style.overflow = prevOverflow;
    };
  }, [fullOpen]);

  const fromDisplay = msg.fromName?.trim()
    ? `${msg.fromName} <${msg.fromAddress}>`
    : msg.fromAddress;
  const who = msg.isMe ? "我" : avatarFor(msg.fromName, msg.fromAddress).label;
  const folderTag = FOLDER_LABEL[msg.folder];
  const showHtml = hasHtml && htmlMode;
  const showOriginal = !tr.info || tr.mode !== "translation";
  const spoofWarn = msg.isMe ? null : senderWarning(msg.fromName, msg.fromAddress);
  // 内嵌图片（cid）已直接渲染在正文中，不再重复列为附件
  const visibleAtts = msg.attachments.filter(
    (a) => !(a.isInline && a.contentId && a.contentType.toLowerCase().startsWith("image/"))
  );
  // 只有邮件确实含远程图片（被阻止模式中的占位标记）时才显示远程图片控制行
  const hasRemoteImages = hasHtml && (msg.htmlBlocked ?? "").includes('class="remote-img-blocked"');
  const baseDoc = loadRemote ? msg.htmlRemote ?? msg.htmlBlocked : msg.htmlBlocked;
  const frameDoc = baseDoc ? applyNightSoften(baseDoc, nightSoften) : "";
  const bubbleAvatar = msg.isMe
    ? { initial: "我", color: hashColor(msg.fromAddress) }
    : avatarFor(msg.fromName, msg.fromAddress);

  useEffect(() => {
    onShowOriginalChange(msg.index, hasHtml && showHtml && showOriginal);
  }, [msg.index, hasHtml, showHtml, showOriginal, onShowOriginalChange]);

  return (
    <div className={`msg ${msg.isMe ? "mine" : "theirs"} ${showHtml && showOriginal ? "has-html" : ""}`}>
      {!msg.isMe && (
        <span className="avatar sm" style={{ background: bubbleAvatar.color }}>
          {bubbleAvatar.initial}
        </span>
      )}
      <div className="msg-col">
        <div className="msg-head">
          <span className="msg-who">{who}</span>
          {folderTag && <span className="folder-tag">{folderTag}</span>}
          <span className="msg-time">{fmtFullTime(msg.dateTimestamp, msg.date)}</span>
          <span className="msg-head-actions">
            {hasHtml && (
              <span className="tip-icon" title={SECURITY_NOTE} aria-label={SECURITY_NOTE} tabIndex={0}>
                ⓘ
              </span>
            )}
          </span>
        </div>
        {spoofWarn && <div className="sender-warn">⚠ {spoofWarn}</div>}
        <div
          className={`bubble ${showHtml && showOriginal ? "html-bubble" : ""} ${
            tr.info ? "has-translation" : ""
          } ${showHtml && nightSoften ? "night-soften" : ""}`}
        >
          <TranslationPanel tr={tr} />
          {showOriginal && (showHtml ? (
            <>
              {hasRemoteImages && (
                <div className="bubble-html-bar">
                  <span className="remote-state">
                    远程图片：{loadRemote ? "已加载" : "未加载"}
                  </span>
                  {loadRemote ? (
                    <button className="link-btn subtle" onClick={() => setLoadRemote(false)}>
                      恢复阻止
                    </button>
                  ) : (
                    <>
                      <button className="link-btn" onClick={() => setLoadRemote(true)}>
                        加载远程图片
                      </button>
                      {!msg.isMe && msg.fromAddress && (
                        <button
                          className="link-btn subtle"
                          title="把此发件人加入远程图片白名单：以后来自该发件人的邮件自动允许远程图片（可在设置中移除）"
                          onClick={() => {
                            onAllowSender(msg.fromAddress);
                            setLoadRemote(true);
                          }}
                        >
                          始终允许此发件人
                        </button>
                      )}
                    </>
                  )}
                </div>
              )}
              <div className="bubble-html-wrap">
                <button
                  type="button"
                  className="bubble-zoom-btn"
                  onClick={() => setFullOpen(true)}
                  title="放大查看完整图文（也可以直接单击气泡里的正文）"
                  aria-label="放大查看完整图文"
                >
                  <span aria-hidden="true">⤢</span> 放大查看
                </button>
                <iframe
                  ref={frameRef}
                  className="bubble-html-frame"
                  style={{ height: frameH }}
                  title={`邮件正文 ${msg.index}`}
                  sandbox="allow-scripts allow-popups allow-popups-to-escape-sandbox"
                  referrerPolicy="no-referrer"
                  srcDoc={frameDoc}
                />
              </div>
            </>
          ) : (
            <div className="bubble-body">
              {msg.bodyNew ||
                (hasHtml
                  ? "（本次没有文字正文，可切换「原文」查看完整图文）"
                  : "（本次无新增正文）")}
            </div>
          ))}
          {visibleAtts.length > 0 && (
            <div className="att-list">
              {visibleAtts.map((a) => (
                <AttachmentCard key={a.index} threadId={threadId} messageIndex={msg.index} att={a} />
              ))}
            </div>
          )}
        </div>
        {(tr.error || tr.note) && (
          <div className={`translation-msg ${tr.error ? "err" : ""}`}>
            {tr.error ? `翻译失败：${tr.error}` : tr.note}
          </div>
        )}
        <div className="msg-tools">
          {!msg.isMe && (
            <>
              <button
                className="btn btn-sm btn-primary reply-main"
                onClick={() => onReply("reply", msg)}
                title="回复这封邮件（打开完整编辑器）"
              >
                回复
              </button>
              <button
                className="btn btn-sm btn-subtle"
                onClick={() => onReply("replyAll", msg)}
                title="回复全部（原发件人 + 收件人 + 抄送）"
              >
                回复全部
              </button>
            </>
          )}
          <button
            className="btn btn-sm btn-subtle"
            onClick={() => onReply("forward", msg)}
            title="转发这封邮件"
          >
            转发
          </button>
          {hasHtml && (
            <span className="seg seg-sm mode-seg" role="group" aria-label="正文显示方式">
              <button
                type="button"
                className={`seg-btn ${!htmlMode ? "active" : ""}`}
                onClick={() => onHtmlModeChange(msg.index, false)}
                title="只显示去掉引用 / 签名后的新内容"
              >
                正文
              </button>
              <button
                type="button"
                className={`seg-btn ${htmlMode ? "active" : ""}`}
                onClick={() => onHtmlModeChange(msg.index, true)}
                title="显示完整原文（含排版、图片与引用）"
              >
                原文
              </button>
            </span>
          )}
          {translateEnabled && (
            <button
              className="btn btn-sm btn-subtle translate-btn"
              onClick={() => void tr.trigger()}
              disabled={tr.loading}
              title="使用本地离线模型把去引用后的正文译成简体中文（不联网、不上传邮件内容）"
            >
              {tr.loading ? "翻译中…" : tr.info ? (tr.mode === "original" ? "显示译文" : "译文") : "翻译"}
            </button>
          )}
          <button
            type="button"
            className="details-toggle"
            onClick={() => setExpanded((v) => !v)}
            aria-expanded={expanded}
            title="详情：收发件人、时间与被剥离的引用"
          >
            {expanded ? "收起详情" : "详情"}
          </button>
        </div>
        {expanded && (
          <div className="details">
            <div className="detail-grid">
              <span>发件人</span>
              <span>{fromDisplay}</span>
              <span>收件人</span>
              <span>{msg.to.join(", ") || "—"}</span>
              <span>抄送</span>
              <span>{msg.cc.join(", ") || "—"}</span>
              <span>时间</span>
              <span>{fmtFullTime(msg.dateTimestamp, msg.date)}</span>
              <span>主题</span>
              <span>{msg.subject ?? "—"}</span>
            </div>
            {msg.hasQuoted && (
              <div className="detail-block">
                <div className="detail-title">被剥离的引用 / 签名（完整保留，不丢失）</div>
                <pre className="raw-pre">{msg.bodyQuoted}</pre>
              </div>
            )}
            <details className="tech-details">
              <summary>技术信息（Message-ID / 原始纯文本正文）</summary>
              <div className="detail-grid tech-grid">
                <span>Message-ID</span>
                <span className="mono">{msg.messageId ?? "—"}</span>
              </div>
              <pre className="raw-pre">{msg.bodyTextRaw}</pre>
            </details>
          </div>
        )}
      </div>
      {msg.isMe && (
        <span className="avatar sm" style={{ background: bubbleAvatar.color }}>
          {bubbleAvatar.initial}
        </span>
      )}
      {fullOpen &&
        hasHtml &&
        createPortal(
          <div
            className="reader-lightbox"
            role="dialog"
            aria-modal="true"
            aria-label={`${msg.subject || "邮件"} 完整图文`}
            onMouseDown={(e) => {
              if (e.target === e.currentTarget) setFullOpen(false);
            }}
          >
            <div className="reader-panel">
              <div className="reader-head">
                <div className="reader-head-main">
                  <div className="reader-subject">{msg.subject || "(无主题)"}</div>
                  <div className="reader-meta">
                    <span>{fromDisplay}</span>
                    <span className="dot">·</span>
                    <span>{fmtFullTime(msg.dateTimestamp, msg.date)}</span>
                  </div>
                </div>
                <div className="reader-actions">
                  {hasRemoteImages && (
                    <>
                      <span className="remote-state">
                        远程图片：{loadRemote ? "已加载" : "未加载"}
                      </span>
                      {loadRemote ? (
                        <button className="btn btn-sm btn-ghost" onClick={() => setLoadRemote(false)}>
                          恢复阻止
                        </button>
                      ) : (
                        <>
                          <button className="btn btn-sm btn-ghost" onClick={() => setLoadRemote(true)}>
                            加载远程图片
                          </button>
                          {!msg.isMe && msg.fromAddress && (
                            <button
                              className="btn btn-sm btn-ghost"
                              title="把此发件人加入远程图片白名单：以后来自该发件人的邮件自动允许远程图片（可在设置中移除）"
                              onClick={() => {
                                onAllowSender(msg.fromAddress);
                                setLoadRemote(true);
                              }}
                            >
                              始终允许此发件人
                            </button>
                          )}
                        </>
                      )}
                    </>
                  )}
                  <button
                    className="btn btn-sm reader-close"
                    onClick={() => setFullOpen(false)}
                    aria-label="关闭全屏查看"
                    title="关闭（Esc）"
                  >
                    ✕ 关闭
                  </button>
                </div>
              </div>
              <iframe
                ref={lightFrameRef}
                className="reader-frame"
                title={`邮件完整图文 ${msg.index}`}
                sandbox="allow-scripts allow-popups allow-popups-to-escape-sandbox"
                referrerPolicy="no-referrer"
                srcDoc={frameDoc}
              />
            </div>
          </div>,
          document.body
        )}
    </div>
  );
}

interface ConversationProps {
  detail: ThreadDetail | null;
  onReply: (kind: ReplyKind, msg: MessageView) => void;
  /** 就地回复：等待撤销窗口结束后真正发送（App 负责发送、刷新与提示） */
  onQuickReply: (replyTo: number, body: string, draftId: number | null) => Promise<void>;
  /** 把就地输入的内容带到完整编辑器（App 删除临时草稿并用该正文打开撰写窗） */
  onExpandReply: (replyTo: number, body: string, draftId: number | null) => Promise<void>;
  onToggleStar: () => void;
  onArchive: () => void;
  onTrash: () => void;
  onMarkUnread: () => void;
  /** 设置中的远程图片策略：allow=全局允许，否则按发件人白名单判断 */
  remoteImages: string;
  remoteAllowSenders: string[];
  onAllowSender: (address: string) => void;
  /** 是否显示本地离线翻译按钮（设置 → 翻译） */
  translateEnabled: boolean;
  /** 深色模式 + 手动开启「夜间柔化」时为 true */
  nightSoften: boolean;
  /** 当前激活账号邮箱（就地回复展示用） */
  accountEmail: string | null;
  /** 就地回复保存草稿后通知 App 刷新草稿列表 */
  onDraftChanged: () => void;
}

export function ConversationView({
  detail,
  onReply,
  onQuickReply,
  onExpandReply,
  onToggleStar,
  onArchive,
  onTrash,
  onMarkUnread,
  remoteImages,
  remoteAllowSenders,
  onAllowSender,
  translateEnabled,
  nightSoften,
  accountEmail,
  onDraftChanged,
}: ConversationProps) {
  // 每封邮件是否显示原文图文的显式覆盖（未设置时按默认规则：有引用→去引用正文；无引用的富文本→原文）
  const [htmlModes, setHtmlModes] = useState<Record<number, boolean>>({});
  const [origShown, setOrigShown] = useState<Record<number, boolean>>({});
  const onHtmlModeChange = useCallback((index: number, showHtml: boolean) => {
    setHtmlModes((prev) => ({ ...prev, [index]: showHtml }));
  }, []);
  const onShowOriginalChange = useCallback((index: number, showing: boolean) => {
    setOrigShown((prev) => (prev[index] === showing ? prev : { ...prev, [index]: showing }));
  }, []);
  useEffect(() => {
    setHtmlModes({});
    setOrigShown({});
  }, [detail?.id]);

  const replyTarget = useMemo(() => {
    const msgs = detail?.messages ?? [];
    for (let i = msgs.length - 1; i >= 0; i--) if (!msgs[i].isMe) return msgs[i];
    return msgs[msgs.length - 1] ?? null;
  }, [detail]);
  const replyWho = replyTarget ? avatarFor(replyTarget.fromName, replyTarget.fromAddress).label : "";

  // ---------------- 就地回复 ----------------
  const [inline, setInline] = useState<{ text: string; replyTo: number | null }>({ text: "", replyTo: null });
  const [inlineDraftId, setInlineDraftId] = useState<number | null>(null);
  const [inlinePending, setInlinePending] = useState<number | null>(null);
  const [inlineSending, setInlineSending] = useState(false);
  const [inlineErr, setInlineErr] = useState<string | null>(null);
  const [inlineNote, setInlineNote] = useState<string | null>(null);
  const inlineRef = useRef({ inline, draftId: null as number | null });
  inlineRef.current = { inline, draftId: inlineDraftId };
  const lastInlineSaved = useRef("");
  const inlineBusy = inlineSending || inlinePending !== null;
  // 就地回复框高度：null = 随内容自动增高（46–160px）；数字 = 用户拖上边框设下的固定高度（超出框内滚动）
  const [inlineManualH, setInlineManualH] = useState<number | null>(null);
  const [resizingInline, setResizingInline] = useState(false);
  const inlineTaRef = useRef<HTMLTextAreaElement | null>(null);
  const inlineReplyRef = useRef<HTMLDivElement | null>(null);
  const inlineDragRef = useRef<{ startY: number; startH: number; maxH: number } | null>(null);

  // 自动增高：仅在未手动拖动时生效；手动高度由下方拖拽逻辑控制
  useEffect(() => {
    const el = inlineTaRef.current;
    if (!el) return;
    if (inlineManualH != null) {
      el.style.height = `${inlineManualH}px`;
      return;
    }
    el.style.height = "auto";
    const border = el.offsetHeight - el.clientHeight;
    const need = Math.ceil(el.scrollHeight + border);
    const h = Math.min(INLINE_AUTO_MAX_H, Math.max(INLINE_MIN_H, need));
    el.style.height = `${h}px`;
  }, [inline.text, inlineManualH, detail?.id, replyTarget?.index]);

  // 窗口尺寸变化时，把已固定的高度重新夹取到「对话列高度的 50%」以内
  useEffect(() => {
    if (inlineManualH == null) return;
    const onResize = () => {
      const el = inlineTaRef.current;
      const reply = inlineReplyRef.current;
      const col = reply?.closest(".conv-col") as HTMLElement | null;
      if (!el || !reply || !col) return;
      const overhead = reply.getBoundingClientRect().height - el.getBoundingClientRect().height;
      const maxH = Math.max(INLINE_MIN_H, Math.floor(col.getBoundingClientRect().height * 0.5 - overhead));
      setInlineManualH((v) => (v == null ? v : Math.min(v, maxH)));
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [inlineManualH]);

  // 拖动上边框调整高度期间：整页光标保持上下箭头并禁止选中文字
  useEffect(() => {
    if (!resizingInline) return;
    document.body.classList.add("inline-resizing");
    return () => document.body.classList.remove("inline-resizing");
  }, [resizingInline]);

  const onInlineResizeDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const el = inlineTaRef.current;
    const reply = inlineReplyRef.current;
    const col = reply?.closest(".conv-col") as HTMLElement | null;
    if (!el || !reply || !col) return;
    e.preventDefault();
    const overhead = reply.getBoundingClientRect().height - el.getBoundingClientRect().height;
    const maxH = Math.max(INLINE_MIN_H, Math.floor(col.getBoundingClientRect().height * 0.5 - overhead));
    inlineDragRef.current = { startY: e.clientY, startH: el.getBoundingClientRect().height, maxH };
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // 指针捕获失败不影响拖动（仍会收到冒泡事件）
    }
    setResizingInline(true);
  };

  const onInlineResizeMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = inlineDragRef.current;
    if (!d) return;
    // 向上拖（clientY 变小）→ 变高；向下拖 → 变矮
    const next = Math.max(INLINE_MIN_H, Math.min(d.maxH, Math.round(d.startH + (d.startY - e.clientY))));
    setInlineManualH(next);
  };

  const endInlineResize = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!inlineDragRef.current) return;
    inlineDragRef.current = null;
    setResizingInline(false);
    try {
      e.currentTarget.releasePointerCapture(e.pointerId);
    } catch {
      // 已释放则忽略
    }
  };

  // 切换对话 / 卸载前把未发送的就地回复保存为草稿，避免丢内容
  useEffect(() => {
    return () => {
      const cur = inlineRef.current;
      if (cur.inline.text.trim() && cur.inline.replyTo != null && lastInlineSaved.current !== cur.inline.text) {
        void api
          .saveDraft({
            id: cur.draftId,
            kind: "reply",
            replyTo: cur.inline.replyTo,
            to: [],
            cc: [],
            bcc: [],
            subject: "",
            body: cur.inline.text,
            attachments: [],
          })
          .catch(() => {});
      }
    };
  }, [detail?.id]);

  useEffect(() => {
    setInline({ text: "", replyTo: null });
    setInlineDraftId(null);
    setInlinePending(null);
    setInlineSending(false);
    setInlineErr(null);
    setInlineNote(null);
    lastInlineSaved.current = "";
    // 切换对话后恢复自动高度
    setInlineManualH(null);
    setResizingInline(false);
    inlineDragRef.current = null;
  }, [detail?.id]);

  // 未输入时回复对象跟随最新一封对方邮件
  useEffect(() => {
    if (!replyTarget) return;
    setInline((prev) => (prev.text.trim() ? prev : { text: "", replyTo: replyTarget.index }));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [replyTarget?.index]);

  // 就地输入防抖自动保存为草稿（与弹窗草稿共用 草稿箱）
  useEffect(() => {
    if (!detail) return;
    const text = inline.text;
    if (!text.trim() || inline.replyTo == null || inlineBusy) return;
    if (lastInlineSaved.current === text) return;
    const timer = window.setTimeout(async () => {
      try {
        const v = await api.saveDraft({
          id: inlineRef.current.draftId,
          kind: "reply",
          replyTo: inline.replyTo,
          to: [],
          cc: [],
          bcc: [],
          subject: "",
          body: text,
          attachments: [],
        });
        lastInlineSaved.current = text;
        if (inlineRef.current.inline.text === text) setInlineDraftId(v.id);
        inlineRef.current.draftId = v.id;
        onDraftChanged();
      } catch {
        // 自动保存失败不打断输入；发送时仍会校验
      }
    }, 1500);
    return () => window.clearTimeout(timer);
  }, [inline, detail, inlineBusy, onDraftChanged]);

  const performInlineSend = async () => {
    if (inlineSending) return;
    const cur = inlineRef.current;
    const text = cur.inline.text.trim();
    if (!text || cur.inline.replyTo == null) return;
    setInlinePending(null);
    setInlineSending(true);
    setInlineErr(null);
    setInlineNote(null);
    try {
      await onQuickReply(cur.inline.replyTo, text, cur.draftId);
      lastInlineSaved.current = "";
      setInline({ text: "", replyTo: replyTarget?.index ?? null });
      setInlineDraftId(null);
      inlineRef.current.draftId = null;
      setInlineManualH(null);
    } catch (e) {
      setInlineErr(String(e));
    } finally {
      setInlineSending(false);
    }
  };

  // 撤销发送倒计时（与撰写弹窗一致的 5 秒窗口）
  useEffect(() => {
    if (inlinePending === null) return;
    if (inlinePending <= 0) {
      void performInlineSend();
      return;
    }
    const timer = window.setTimeout(() => {
      setInlinePending((v) => (v === null ? null : v - 1));
    }, 1000);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [inlinePending]);

  const requestInlineSend = () => {
    if (inlineBusy || !detail) return;
    setInlineErr(null);
    setInlineNote(null);
    if (!inline.text.trim()) {
      setInlineErr("请先输入回复内容");
      return;
    }
    setInlinePending(5);
  };

  const expandToCompose = async () => {
    if (inlineBusy || !detail) return;
    // 允许空内容直接打开完整编辑器：此时等价于点击气泡下的「回复」（默认签名/引用，不生成空草稿）
    const raw = inline.text;
    const text = raw.trim();
    const to = inline.replyTo ?? replyTarget?.index ?? null;
    if (to == null) return;
    const dId = inlineDraftId;
    lastInlineSaved.current = raw;
    try {
      await onExpandReply(to, text, dId);
      setInline({ text: "", replyTo: replyTarget?.index ?? null });
      setInlineDraftId(null);
      inlineRef.current.draftId = null;
      setInlineManualH(null);
    } catch (e) {
      setInlineErr(String(e));
    }
  };

  if (!detail) {
    return (
      <section className="conv-col empty-col">
        <div className="empty big">
          <div className="empty-glyph">✉</div>
          <div>选择左侧的一条对话开始阅读</div>
          <div className="muted small">对话视图：按时间从上到下，自动剥离引用与签名；HTML 邮件可切换原文图文</div>
        </div>
      </section>
    );
  }

  const origCount = detail.messages.reduce((n, m) => n + (origShown[m.index] ? 1 : 0), 0);
  const footerText =
    origCount > 0
      ? `当前有 ${origCount} 封显示原文（含引用与签名）· 其余为去引用正文 · 点「正文」可切回去引用内容`
      : "已按去引用正文显示 · 点「详情」可看被剥离的原文 · 回复/转发将带上引用并归入本对话";

  return (
    <section className="conv-col">
      <div className="conv-head">
        <div className="conv-head-main">
          <h2 className="conv-subject">{detail.subject || "(无主题)"}</h2>
          <div className="conv-meta">
            <span>{detail.messageCount} 封消息</span>
            <span className="dot">·</span>
            <span>参与者：{detail.participants.join("、") || "—"}</span>
            {detail.starred && <span className="star">★ 已星标</span>}
          </div>
        </div>
        <div className="conv-actions">
          <button className="btn btn-sm" onClick={onToggleStar} title="切换星标（持久化到本地）">
            {detail.starred ? "★ 取消星标" : "☆ 星标"}
          </button>
          <button className="btn btn-sm" onClick={onArchive} title="移出收件箱，放入归档">
            归档
          </button>
          <button className="btn btn-sm" onClick={onMarkUnread} title="标为未读并关闭对话">
            标为未读
          </button>
          <button className="btn btn-sm btn-danger" onClick={onTrash} title="移入垃圾箱（同步到服务器）">
            删除
          </button>
        </div>
      </div>
      <div className="timeline">
        {detail.messages.map((m) => {
          const defaultHtml = !!m.htmlBlocked && !m.hasQuoted;
          const mode = htmlModes[m.index] === undefined ? defaultHtml : htmlModes[m.index];
          return (
            <MessageBubble
              key={m.index}
              threadId={detail.id}
              msg={m}
              onReply={onReply}
              remoteImages={remoteImages}
              remoteAllowSenders={remoteAllowSenders}
              onAllowSender={onAllowSender}
              translateEnabled={translateEnabled}
              nightSoften={nightSoften}
              htmlMode={mode}
              onHtmlModeChange={onHtmlModeChange}
              onShowOriginalChange={onShowOriginalChange}
            />
          );
        })}
      </div>

      {replyTarget && (
        <div
          ref={inlineReplyRef}
          className={`inline-reply ${resizingInline ? "resizing" : ""}`}
          aria-label="就地回复"
        >
          <div
            className="inline-resize"
            role="separator"
            aria-orientation="horizontal"
            aria-label="拖动调整回复框高度，双击恢复自动高度"
            title="按住向上或向下拖动，可调整回复框高度；双击恢复自动高度"
            onPointerDown={onInlineResizeDown}
            onPointerMove={onInlineResizeMove}
            onPointerUp={endInlineResize}
            onPointerCancel={endInlineResize}
            onDoubleClick={() => {
              inlineDragRef.current = null;
              setResizingInline(false);
              setInlineManualH(null);
            }}
          >
            <span className="inline-resize-grip" aria-hidden="true" />
          </div>
          {inlinePending !== null && (
            <div className="send-undo-bar" role="status" aria-live="polite">
              <span className="send-undo-text">
                {inlinePending > 0 ? `回复将在 ${inlinePending} 秒后发送…` : "正在发送…"}
              </span>
              <div className="send-undo-actions">
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    setInlinePending(null);
                    setInlineNote("已撤销发送，可继续编辑。");
                  }}
                >
                  撤销发送
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  onClick={() => {
                    setInlinePending(null);
                    void performInlineSend();
                  }}
                >
                  立即发送
                </button>
              </div>
            </div>
          )}
          <div className="inline-head">
            <span className="inline-to">
              回复 <b>{replyWho}</b>
            </span>
            <span className="inline-hint">将自动附带引用原文 · 5 秒内可撤销</span>
          </div>
          <textarea
            ref={inlineTaRef}
            className="inline-input"
            rows={2}
            value={inline.text}
            onChange={(e) => {
              setInlineNote(null);
              setInline((prev) => ({ ...prev, text: e.target.value }));
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                requestInlineSend();
              }
            }}
            placeholder={`输入回复 ${replyWho} 的内容…（Enter 发送，Shift+Enter 换行）`}
            disabled={inlineBusy}
            aria-label="回复内容"
          />
          {inlineNote && <div className="inline-note">{inlineNote}</div>}
          {inlineErr && <div className="test-result fail">{inlineErr}</div>}
          <div className="inline-foot">
            <span className="muted small">{accountEmail ? `以 ${accountEmail} 发送` : ""}</span>
            <div className="inline-actions">
              <button
                type="button"
                className="btn btn-sm btn-subtle"
                onClick={() => void expandToCompose()}
                disabled={inlineBusy}
                title="打开完整编辑器（已输入的内容会带过去；没有输入也可直接打开）"
              >
                展开完整编辑器
              </button>
              <button
                type="button"
                className="btn btn-sm btn-primary"
                onClick={requestInlineSend}
                disabled={inlineBusy || !inline.text.trim()}
              >
                {inlineSending ? "发送中…" : inlinePending !== null ? "等待发送…" : "发送"}
              </button>
            </div>
          </div>
        </div>
      )}

      <div className="readonly-bar">{footerText}</div>
    </section>
  );
}
