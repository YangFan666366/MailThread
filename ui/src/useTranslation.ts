import { useCallback, useEffect, useState } from "react";
import { api } from "./api";

export type TranslationMode = "compare" | "translation" | "original";

export interface TranslationInfo {
  text: string;
  cached: boolean;
}

export interface MessageTranslation {
  enabled: boolean;
  info: TranslationInfo | null;
  loading: boolean;
  error: string | null;
  note: string | null;
  mode: TranslationMode;
  setMode: (m: TranslationMode) => void;
  /** 首次点击：调用后端本地离线翻译；已有译文时：回到对照显示 */
  trigger: () => Promise<void>;
}

/**
 * 单条消息的本地离线翻译状态。
 * - 切换消息 / 关闭翻译开关时自动重置；
 * - 译文只来自后端本地模型，不上传任何内容。
 */
export function useMessageTranslation(
  messageId: number | null,
  enabled: boolean
): MessageTranslation {
  const [info, setInfo] = useState<TranslationInfo | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [mode, setMode] = useState<TranslationMode>("compare");

  useEffect(() => {
    setInfo(null);
    setLoading(false);
    setError(null);
    setNote(null);
    setMode("compare");
  }, [messageId]);

  useEffect(() => {
    if (!enabled) {
      setInfo(null);
      setLoading(false);
      setError(null);
      setNote(null);
      setMode("compare");
    }
  }, [enabled]);

  const trigger = useCallback(async () => {
    if (!enabled || messageId == null || loading) return;
    if (info) {
      setMode("compare");
      return;
    }
    setLoading(true);
    setError(null);
    setNote(null);
    try {
      const r = await api.translateMessage(messageId);
      if (r.skipped) {
        setNote(r.note ?? "无需翻译");
      } else {
        setInfo({ text: r.translatedText, cached: r.cached });
        setMode("compare");
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, [enabled, messageId, loading, info]);

  return { enabled, info, loading, error, note, mode, setMode, trigger };
}
