import type { MessageTranslation, TranslationMode } from "./useTranslation";

const MODES: { key: TranslationMode; label: string; title: string }[] = [
  { key: "compare", label: "对照", title: "同时显示译文与原文" },
  { key: "translation", label: "仅译文", title: "只显示译文，隐藏原文" },
  { key: "original", label: "仅原文", title: "隐藏译文，只看原文（可再点「显示译文」恢复）" },
];

/**
 * 译文块：显示本地离线模型生成的译文，并可切换「对照 / 仅译文 / 仅原文」。
 * 没有译文或处于「仅原文」模式时不渲染。
 */
export function TranslationPanel({ tr }: { tr: MessageTranslation }) {
  if (!tr.info || tr.mode === "original") return null;
  return (
    <div className="translation-box" role="region" aria-label="本地离线译文">
      <div className="translation-head">
        <span className="translation-title">译文</span>
        <span className="translation-tag">
          本地离线 · 英→中{tr.info.cached ? " · 缓存" : ""}
        </span>
        <span className="translation-modes">
          {MODES.map((m) => (
            <button
              key={m.key}
              type="button"
              className={`translation-mode ${tr.mode === m.key ? "active" : ""}`}
              onClick={() => tr.setMode(m.key)}
              title={m.title}
            >
              {m.label}
            </button>
          ))}
        </span>
      </div>
      <div className="translation-text">{tr.info.text}</div>
    </div>
  );
}
