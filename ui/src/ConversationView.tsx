import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import type { MessageView, ThreadDetail } from "./types";
import { AttachmentCard } from "./AttachmentCard";
import { fmtFullTime, hashColor, initialOf, prettyNameOf, senderInAllowlist, senderWarning } from "./util";
import { useMessageTranslation } from "./useTranslation";
import { TranslationPanel } from "./TranslationPanel";

export type ReplyKind = "reply" | "replyAll" | "forward";

const FOLDER_LABEL: Record<string, string> = {
  Sent: "已发送",
  Archive: "归档",
  Trash: "垃圾箱",
  Drafts: "草稿",
};

function MessageBubble({
  threadId,
  msg,
  onReply,
  remoteImages,
  remoteAllowSenders,
  onAllowSender,
  translateEnabled,
}: {
  threadId: number;
  msg: MessageView;
  onReply: (kind: ReplyKind, msg: MessageView) => void;
  remoteImages: string;
  remoteAllowSenders: string[];
  onAllowSender: (address: string) => void;
  translateEnabled: boolean;
}) {
  const [expanded, setExpanded] = useState(false);
  const tr = useMessageTranslation(msg.index, translateEnabled);
  const hasHtml = !!msg.htmlBlocked;
  const defaultAllowRemote =
    remoteImages === "allow" || senderInAllowlist(msg.fromAddress, remoteAllowSenders);
  const [htmlMode, setHtmlMode] = useState(hasHtml);
  const [loadRemote, setLoadRemote] = useState(defaultAllowRemote);
  const [fullOpen, setFullOpen] = useState(false);
  useEffect(() => {
    setHtmlMode(!!msg.htmlBlocked);
    setFullOpen(false);
  }, [msg.index, msg.htmlBlocked]);
  useEffect(() => {
    setLoadRemote(defaultAllowRemote);
  }, [msg.index, defaultAllowRemote]);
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
  const who = msg.fromName?.trim() || prettyNameOf(msg.fromAddress);
  const folderTag = FOLDER_LABEL[msg.folder];
  const showHtml = hasHtml && htmlMode;
  const showOriginal = !tr.info || tr.mode !== "translation";
  const spoofWarn = msg.isMe ? null : senderWarning(msg.fromName, msg.fromAddress);
  // 内嵌图片（cid）已直接渲染在正文中，不再重复列为附件
  const visibleAtts = msg.attachments.filter(
    (a) => !(a.isInline && a.contentId && a.contentType.toLowerCase().startsWith("image/"))
  );
  const frameDoc = loadRemote ? msg.htmlRemote ?? msg.htmlBlocked : msg.htmlBlocked;

  return (
    <div className={`msg ${msg.isMe ? "mine" : "theirs"}`}>
      {!msg.isMe && (
        <span className="avatar sm" style={{ background: hashColor(msg.fromAddress) }}>
          {initialOf(msg.fromAddress)}
        </span>
      )}
      <div className="msg-col">
        <div className="msg-head">
          <span className="msg-who">{msg.isMe ? "我" : who}</span>
          {folderTag && <span className="folder-tag">{folderTag}</span>}
          <span className="msg-time">{fmtFullTime(msg.dateTimestamp, msg.date)}</span>
        </div>
        {spoofWarn && <div className="sender-warn">⚠ {spoofWarn}</div>}
        <div
          className={`bubble ${showHtml && showOriginal ? "html-bubble" : ""} ${
            tr.info ? "has-translation" : ""
          }`}
        >
          <TranslationPanel tr={tr} />
          {showOriginal && (showHtml ? (
            <>
              <div className="bubble-html-bar">
                {loadRemote ? (
                  <>
                    <span className="remote-state allowed">
                      {remoteImages === "allow" ? "远程图片：已允许" : "远程图片：已允许（仅此邮件）"}
                    </span>
                    <button className="link-btn" onClick={() => setLoadRemote(false)}>
                      恢复阻止
                    </button>
                  </>
                ) : (
                  <>
                    <span className="remote-state">远程图片：已阻止</span>
                    <button className="link-btn" onClick={() => setLoadRemote(true)}>
                      加载远程图片
                    </button>
                    {!msg.isMe && msg.fromAddress && (
                      <button
                        className="link-btn"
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
                <button
                  className="link-btn"
                  onClick={() => setFullOpen(true)}
                  title="全屏查看完整图文（覆盖整个窗口，可滚动、可点链接，Esc 关闭）"
                >
                  全屏查看
                </button>
              </div>
              <div className="bubble-html-wrap">
                <iframe
                  className="bubble-html-frame"
                  title={`邮件正文 ${msg.index}`}
                  sandbox="allow-popups allow-popups-to-escape-sandbox"
                  referrerPolicy="no-referrer"
                  srcDoc={frameDoc ?? ""}
                  scrolling="no"
                  tabIndex={-1}
                />
                <button
                  type="button"
                  className="bubble-html-open"
                  onClick={() => setFullOpen(true)}
                  title="点击全屏查看完整图文"
                  aria-label="全屏查看完整图文"
                >
                  <span className="bubble-html-zoom">⤢ 点击全屏</span>
                </button>
              </div>
              <div className="bubble-html-hint">
                HTML 正文已经白名单清洗并在禁用脚本的沙箱中渲染；点击图文可在全屏层查看完整内容（远程图片默认不加载）。
              </div>
            </>
          ) : (
            <div className="bubble-body">
              {msg.bodyNew || (hasHtml ? "（本次无新增正文，可点「图文显示」查看完整邮件）" : "（本次无新增正文）")}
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
              <button className="link-btn" onClick={() => onReply("reply", msg)}>
                回复
              </button>
              <button className="link-btn" onClick={() => onReply("replyAll", msg)}>
                回复全部
              </button>
            </>
          )}
          <button className="link-btn" onClick={() => onReply("forward", msg)}>
            转发
          </button>
          {translateEnabled && (
            <button
              className="link-btn translation-btn"
              onClick={() => void tr.trigger()}
              disabled={tr.loading}
              title="使用本地离线模型把去引用后的正文译成简体中文（不联网、不上传邮件内容）"
            >
              {tr.loading ? "翻译中…" : tr.info ? (tr.mode === "original" ? "显示译文" : "译文") : "翻译"}
            </button>
          )}
          {hasHtml && (
            <button
              className="link-btn"
              onClick={() => setHtmlMode((v) => !v)}
              title="图文渲染会显示完整邮件（含样式与图片，引用不折叠）；纯文本模式只显示去引用后的新内容"
            >
              {htmlMode ? "纯文本（去引用）" : "图文显示"}
            </button>
          )}
          <button className="link-btn" onClick={() => setExpanded((v) => !v)}>
            {expanded ? "收起详情" : msg.hasQuoted ? "查看详情（含被剥离的引用）" : "查看详情"}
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
              <span>Message-ID</span>
              <span className="mono">{msg.messageId ?? "—"}</span>
            </div>
            {msg.hasQuoted && (
              <div className="detail-block">
                <div className="detail-title">被剥离的引用 / 签名（完整保留，不丢失）</div>
                <pre className="raw-pre">{msg.bodyQuoted}</pre>
              </div>
            )}
            <div className="detail-block">
              <div className="detail-title">原始纯文本正文</div>
              <pre className="raw-pre">{msg.bodyTextRaw}</pre>
            </div>
          </div>
        )}
      </div>
      {msg.isMe && (
        <span className="avatar sm" style={{ background: hashColor(msg.fromAddress) }}>
          {initialOf(msg.fromAddress)}
        </span>
      )}
      {fullOpen &&
        showHtml &&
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
                  {loadRemote ? (
                    <>
                      <span className="remote-state allowed">
                        {remoteImages === "allow" ? "远程图片：已允许" : "远程图片：已允许（仅此邮件）"}
                      </span>
                      <button className="btn btn-sm btn-ghost" onClick={() => setLoadRemote(false)}>
                        恢复阻止
                      </button>
                    </>
                  ) : (
                    <>
                      <span className="remote-state">远程图片：已阻止</span>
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
                className="reader-frame"
                title={`邮件完整图文 ${msg.index}`}
                sandbox="allow-popups allow-popups-to-escape-sandbox"
                referrerPolicy="no-referrer"
                srcDoc={frameDoc ?? ""}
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
}

export function ConversationView({
  detail,
  onReply,
  onToggleStar,
  onArchive,
  onTrash,
  onMarkUnread,
  remoteImages,
  remoteAllowSenders,
  onAllowSender,
  translateEnabled,
}: ConversationProps) {
  if (!detail) {
    return (
      <section className="conv-col empty-col">
        <div className="empty big">
          <div className="empty-glyph">✉</div>
          <div>选择左侧的一条对话开始阅读</div>
          <div className="muted small">对话视图：按时间从上到下，自动剥离引用与签名；HTML 邮件可图文渲染</div>
        </div>
      </section>
    );
  }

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
          <button
            className="btn btn-sm"
            onClick={onToggleStar}
            title="切换星标（持久化到本地）"
          >
            {detail.starred ? "★ 取消星标" : "☆ 星标"}
          </button>
          <button className="btn btn-sm" onClick={onArchive} title="移出收件箱，放入归档">
            归档
          </button>
          <button className="btn btn-sm" onClick={onMarkUnread} title="标为未读并关闭对话">
            标为未读
          </button>
          <button className="btn btn-sm btn-danger" onClick={onTrash} title="移入垃圾箱（本地状态）">
            删除
          </button>
        </div>
      </div>
      <div className="timeline">
        {detail.messages.map((m) => (
          <MessageBubble
            key={m.index}
            threadId={detail.id}
            msg={m}
            onReply={onReply}
            remoteImages={remoteImages}
            remoteAllowSenders={remoteAllowSenders}
            onAllowSender={onAllowSender}
            translateEnabled={translateEnabled}
          />
        ))}
      </div>
      <div className="readonly-bar">
        引用与签名已剥离（点「查看详情」看被剥离原文）· 回复/转发将带上引用并在发送后归入本对话
      </div>
    </section>
  );
}
