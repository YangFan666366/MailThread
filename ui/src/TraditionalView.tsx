import { useEffect, useState } from "react";
import type { MessageDetail } from "./types";
import { AttachmentCard } from "./AttachmentCard";
import { applyNightSoften, avatarFor, fmtFullTime, hashColor, senderWarning } from "./util";
import type { ReplyKind } from "./ConversationView";
import { useMessageTranslation } from "./useTranslation";
import { TranslationPanel } from "./TranslationPanel";

const FOLDER_LABEL: Record<string, string> = {
  INBOX: "收件箱",
  Sent: "已发送",
  Archive: "归档",
  Trash: "垃圾箱",
  Drafts: "草稿",
};

interface Props {
  detail: MessageDetail | null;
  busy: boolean;
  /** 设置中的远程图片策略：true=默认允许（全局允许或发件人在白名单） */
  defaultAllowRemote: boolean;
  /** 把当前发件人加入远程图片白名单 */
  onAllowSender: (address: string) => void;
  onReply: (kind: ReplyKind, messageId: number) => void;
  onToggleStar: (id: number) => void;
  onSetRead: (id: number, read: boolean) => void;
  onTrash: (id: number) => void;
  onOpenThread: (threadId: number) => void;
  /** 是否显示本地离线翻译按钮 */
  translateEnabled: boolean;
  /** 深色模式 + 手动开启「夜间柔化」时为 true */
  nightSoften: boolean;
}

const SECURITY_NOTE =
  "HTML 正文经白名单清洗（去除脚本与危险链接），在无同源权限的沙箱 iframe 中渲染；远程图片默认不加载。";

/**
 * 传统视图：阅读 pane（标准邮件阅读体验）。
 * - 正文 HTML 仅渲染后端 `html-sanitize` 清洗后的文档，放在无 allow-scripts 的沙箱 iframe 中；
 * - 远程图片默认不加载（可逐封或通过设置允许）；
 * - 与对话视图共享同一份本地数据。
 */
export function TraditionalView({
  detail,
  busy,
  defaultAllowRemote,
  onAllowSender,
  onReply,
  onToggleStar,
  onSetRead,
  onTrash,
  onOpenThread,
  translateEnabled,
  nightSoften,
}: Props) {
  const [htmlMode, setHtmlMode] = useState(true);
  const [loadRemote, setLoadRemote] = useState(defaultAllowRemote);
  const tr = useMessageTranslation(detail?.id ?? null, translateEnabled);

  useEffect(() => {
    if (!detail) return;
    setHtmlMode(!!detail.htmlBlocked);
    setLoadRemote(defaultAllowRemote);
  }, [detail?.id, defaultAllowRemote]);

  if (!detail) {
    return (
      <section className="conv-col empty-col">
        <div className="empty big">
          <div className="empty-glyph">✉</div>
          <div>{busy ? "正在加载邮件…" : "选择左侧一封邮件开始阅读"}</div>
          <div className="muted small">
            传统视图：邮件列表 + 阅读 pane；标准操作（回复 / 转发 / 删除 / 星标 / 标记已读）
          </div>
        </div>
      </section>
    );
  }

  const who = detail.isMe ? "我" : avatarFor(detail.fromName, detail.fromAddress).label;
  const fromAv = detail.isMe
    ? { initial: "我", color: hashColor(detail.fromAddress || "我") }
    : avatarFor(detail.fromName, detail.fromAddress);
  const fromDisplay = detail.fromDisplay || detail.fromAddress;
  const folderLabel = FOLDER_LABEL[detail.folder];
  const hasHtml = !!detail.htmlBlocked;
  const hasRemoteImages = hasHtml && (detail.htmlBlocked ?? "").includes('class="remote-img-blocked"');
  const baseDoc = loadRemote ? detail.htmlRemote ?? detail.htmlBlocked : detail.htmlBlocked;
  const frameDoc = baseDoc ? applyNightSoften(baseDoc, nightSoften) : "";
  const spoofWarn = detail.isMe ? null : senderWarning(detail.fromName, detail.fromAddress);
  const visibleAtts = detail.attachments.filter(
    (a) => !(a.isInline && a.contentId && a.contentType.toLowerCase().startsWith("image/"))
  );

  return (
    <section className="conv-col">
      <div className="conv-head">
        <div className="conv-head-main">
          <h2 className="conv-subject">{detail.subject || "(无主题)"}</h2>
          <div className="conv-meta">
            <span className="avatar xs" style={{ background: fromAv.color }}>
              {fromAv.initial}
            </span>
            <span>{detail.isMe ? "我" : who}</span>
            <span className="dot">·</span>
            <span>{fmtFullTime(detail.dateTimestamp, detail.date)}</span>
            {folderLabel && <span className="folder-tag">{folderLabel}</span>}
            {detail.isStarred && <span className="star">★ 已星标</span>}
            {!detail.isRead && <span className="unread">未读</span>}
          </div>
        </div>
        <div className="conv-actions wrap">
          <button className="btn btn-sm" onClick={() => onReply("reply", detail.id)} title="回复此邮件">
            回复
          </button>
          <button
            className="btn btn-sm"
            onClick={() => onReply("replyAll", detail.id)}
            title="回复全部（原发件人 + 收件人 + 抄送，排除自己）"
          >
            回复全部
          </button>
          <button className="btn btn-sm" onClick={() => onReply("forward", detail.id)} title="转发此邮件">
            转发
          </button>
          {translateEnabled && (
            <button
              className="btn btn-sm"
              onClick={() => void tr.trigger()}
              disabled={tr.loading}
              title="使用本地离线模型把去引用后的正文译成简体中文（不联网、不上传邮件内容）"
            >
              {tr.loading ? "翻译中…" : tr.info ? (tr.mode === "original" ? "显示译文" : "译文") : "翻译"}
            </button>
          )}
          <button
            className="btn btn-sm"
            onClick={() => onToggleStar(detail.id)}
            title="切换此邮件星标（与对话星标相互独立）"
          >
            {detail.isStarred ? "★ 取消星标" : "☆ 星标"}
          </button>
          {detail.isRead ? (
            <button
              className="btn btn-sm"
              onClick={() => onSetRead(detail.id, false)}
              title="标为未读"
            >
              标为未读
            </button>
          ) : (
            <button className="btn btn-sm" onClick={() => onSetRead(detail.id, true)} title="标为已读">
              标为已读
            </button>
          )}
          <button
            className="btn btn-sm btn-danger"
            onClick={() => onTrash(detail.id)}
            title="移入垃圾箱（本地状态）"
          >
            删除
          </button>
          {detail.threadId != null && (
            <button
              className="btn btn-sm"
              onClick={() => onOpenThread(detail.threadId as number)}
              title="切换到对话视图并打开所属对话"
            >
              在对话视图中打开
            </button>
          )}
        </div>
      </div>

      <div className="read-pane">
        {spoofWarn && <div className="sender-warn">⚠ {spoofWarn}</div>}
        <div className="detail-grid read-meta">
          <span>发件人</span>
          <span>{fromDisplay}</span>
          <span>收件人</span>
          <span>{detail.to.join(", ") || "—"}</span>
          <span>抄送</span>
          <span>{detail.cc.join(", ") || "—"}</span>
          {detail.bcc.length > 0 && (
            <>
              <span>密送</span>
              <span>{detail.bcc.join(", ")}</span>
            </>
          )}
          <span>时间</span>
          <span>{fmtFullTime(detail.dateTimestamp, detail.date)}</span>
          <span>文件夹</span>
          <span>{folderLabel ?? detail.folder}</span>
        </div>
        <details className="tech-details">
          <summary>技术信息（Message-ID）</summary>
          <span className="mono">{detail.messageId ?? "—"}</span>
        </details>

        <div className="read-toolbar">
          <div className="seg seg-sm">
            {hasHtml && (
              <button
                className={`seg-btn ${htmlMode ? "active" : ""}`}
                onClick={() => setHtmlMode(true)}
                title="显示 HTML 正文（白名单清洗 + 沙箱 iframe，不执行脚本）"
              >
                HTML 渲染
              </button>
            )}
            <button
              className={`seg-btn ${!htmlMode ? "active" : ""}`}
              onClick={() => setHtmlMode(false)}
              title="显示纯文本正文（含引用原文）"
            >
              纯文本
            </button>
          </div>
          {hasHtml && htmlMode && hasRemoteImages && (
            <div className="remote-bar">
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
                  {!detail.isMe && detail.fromAddress && (
                    <button
                      className="link-btn subtle"
                      title="把此发件人加入白名单：以后来自该发件人的邮件自动允许远程图片（可在设置中移除）"
                      onClick={() => {
                        onAllowSender(detail.fromAddress);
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
          {hasHtml && (
            <span className="tip-icon" title={SECURITY_NOTE} aria-label={SECURITY_NOTE} tabIndex={0}>
              ⓘ
            </span>
          )}
          {detail.hasQuoted && !htmlMode && (
            <span className="muted small">（纯文本含被引用的历史内容；对话视图已自动折叠）</span>
          )}
        </div>

        {tr.error && <div className="translation-msg err">翻译失败：{tr.error}</div>}
        {tr.note && <div className="translation-msg">{tr.note}</div>}
        <TranslationPanel tr={tr} />
        {tr.info && tr.mode === "translation" ? null : htmlMode && hasHtml ? (
          <>
            <iframe
              className={`mail-html-frame ${nightSoften ? "night-soften" : ""}`}
              title={`邮件正文 ${detail.id}`}
              sandbox="allow-scripts allow-popups allow-popups-to-escape-sandbox"
              referrerPolicy="no-referrer"
              srcDoc={frameDoc}
            />
          </>
        ) : (
          <pre className="read-plain">{detail.bodyText || "（无正文）"}</pre>
        )}

        {detail.attachments.length > 0 && (
          <div className="att-list read-atts">
            <div className="detail-title">附件（{detail.attachments.length}）</div>
            {detail.attachments.map((a) => (
              <AttachmentCard
                key={a.index}
                threadId={detail.threadId ?? -1}
                messageIndex={detail.id}
                att={a}
              />
            ))}
          </div>
        )}
      </div>
    </section>
  );
}
