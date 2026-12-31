import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type {
  AccountInfo,
  MailSyncedEvent,
  ComposePrefill,
  DraftSummary,
  DraftView,
  MessageDetail,
  MessageSummary,
  SearchHit,
  SendResult,
  SettingsView,
  ThreadDetail,
  ThreadSummary,
} from "./types";
import { AddAccountModal } from "./AddAccountModal";
import { ComposeModal } from "./ComposeModal";
import { ConversationView, type ReplyKind } from "./ConversationView";
import { TraditionalView } from "./TraditionalView";
import { SettingsModal } from "./SettingsModal";
import { avatarFor, displayNameFor, fmtListTime, hashColor, initialOf, parseFrom, senderInAllowlist } from "./util";

type FolderKey = "INBOX" | "Sent" | "Drafts" | "Archive" | "Trash";
type ViewMode = "conversation" | "traditional";

const FOLDERS: { key: FolderKey; label: string }[] = [
  { key: "INBOX", label: "收件箱" },
  { key: "Sent", label: "已发送" },
  { key: "Drafts", label: "草稿" },
  { key: "Archive", label: "归档" },
  { key: "Trash", label: "垃圾箱" },
];

const FOLDER_LABEL: Record<string, string> = {
  INBOX: "收件箱",
  Sent: "已发送",
  Drafts: "草稿",
  Archive: "归档",
  Trash: "垃圾箱",
};

const EMPTY_COMPOSE = {
  open: false,
  prefill: null as ComposePrefill | null,
  replyTo: null as number | null,
  draft: null as DraftView | null,
  initialBody: null as string | null,
};

export default function App() {
  const [accounts, setAccounts] = useState<AccountInfo[]>([]);
  const [threads, setThreads] = useState<ThreadSummary[]>([]);
  const [folder, setFolder] = useState<FolderKey>("INBOX");
  const [viewMode, setViewMode] = useState<ViewMode>(() =>
    window.localStorage.getItem("maildesk.view") === "traditional" ? "traditional" : "conversation"
  );
  const [selectedThreadId, setSelectedThreadId] = useState<number | null>(null);
  const [detail, setDetail] = useState<ThreadDetail | null>(null);
  const [msgList, setMsgList] = useState<MessageSummary[]>([]);
  const [selectedMsgId, setSelectedMsgId] = useState<number | null>(null);
  const [msgDetail, setMsgDetail] = useState<MessageDetail | null>(null);
  const [msgBusy, setMsgBusy] = useState(false);
  const [drafts, setDrafts] = useState<DraftSummary[]>([]);
  const [settings, setSettings] = useState<SettingsView | null>(null);
  const [search, setSearch] = useState("");
  const [searchHits, setSearchHits] = useState<SearchHit[]>([]);
  const [searching, setSearching] = useState(false);
  const [modalOpen, setModalOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [compose, setCompose] = useState(EMPTY_COMPOSE);
  const [selectedIds, setSelectedIds] = useState<Set<number>>(new Set());
  const [loadingOlder, setLoadingOlder] = useState(false);
  const lastThreadRef = useRef<number | null>(null);
  const toastTimer = useRef<number | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const [helpOpen, setHelpOpen] = useState(false);
  const [sidebarHidden, setSidebarHidden] = useState(() => window.localStorage.getItem("maildesk.sidebar") === "0");
  const [listHidden, setListHidden] = useState(() => window.localStorage.getItem("maildesk.list") === "0");
  /** 供后端同步事件回调读取最新界面状态 */
  const liveRef = useRef({ activeId: null as number | null, folder: "INBOX" as FolderKey, viewMode: "conversation" as ViewMode });

  const activeAccount = accounts.find((a) => a.active) ?? null;
  const searchingNow = search.trim().length > 0;
  liveRef.current = { activeId: activeAccount?.id ?? null, folder, viewMode };

  const showToast = (msg: string) => {
    setToast(msg);
    if (toastTimer.current !== null) window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 6000);
  };

  // 主题：根据设置写入 <html data-theme>
  useEffect(() => {
    const theme = settings?.theme === "dark" ? "dark" : "light";
    document.documentElement.setAttribute("data-theme", theme);
  }, [settings?.theme]);

  useEffect(() => {
    window.localStorage.setItem("maildesk.sidebar", sidebarHidden ? "0" : "1");
  }, [sidebarHidden]);
  useEffect(() => {
    window.localStorage.setItem("maildesk.list", listHidden ? "0" : "1");
  }, [listHidden]);

  const reloadAccounts = useCallback(async (): Promise<AccountInfo[]> => {
    try {
      const accs = await api.listAccounts();
      setAccounts(accs);
      return accs;
    } catch (e) {
      setError(String(e));
      return [];
    }
  }, []);

  const reloadSettings = useCallback(async (): Promise<SettingsView | null> => {
    try {
      const s = await api.getSettings();
      setSettings(s);
      return s;
    } catch (e) {
      setError(String(e));
      return null;
    }
  }, []);

  const loadThreads = useCallback(async (f: FolderKey) => {
    try {
      setThreads(await api.listThreads(f));
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const loadMessages = useCallback(async (f: FolderKey) => {
    try {
      setMsgList(await api.listMessages(f));
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const loadDrafts = useCallback(async () => {
    try {
      setDrafts(await api.listDrafts());
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const loadFolderData = useCallback(
    async (f: FolderKey, mode: ViewMode = viewMode) => {
      if (f === "Drafts") {
        await loadDrafts();
        return;
      }
      if (mode === "traditional") await loadMessages(f);
      else await loadThreads(f);
    },
    [viewMode, loadDrafts, loadMessages, loadThreads]
  );

  useEffect(() => {
    (async () => {
      const accs = await reloadAccounts();
      await reloadSettings();
      if (accs.some((a) => a.active)) {
        if (viewMode === "traditional") await loadMessages("INBOX");
        else await loadThreads("INBOX");
        await loadDrafts();
      }
      // 首次进入若停留在草稿文件夹（不会，默认 INBOX）
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 搜索结果（输入防抖 220ms；本地 FTS5，同时覆盖主题/正文/发件人）
  useEffect(() => {
    const q = search.trim();
    if (!q) {
      setSearchHits([]);
      setSearching(false);
      return;
    }
    setSearching(true);
    const timer = window.setTimeout(async () => {
      try {
        const hits = await api.searchMessages(q, 80);
        setSearchHits(hits);
      } catch (e) {
        setError(String(e));
        setSearchHits([]);
      } finally {
        setSearching(false);
      }
    }, 220);
    return () => window.clearTimeout(timer);
  }, [search, activeAccount?.id]);

  // 自动同步（按设置频率；仅真实 IMAP 账号）
  useEffect(() => {
    const min = settings?.syncIntervalMin ?? 0;
    if (!min || min <= 0 || !activeAccount || activeAccount.demo) return;
    const accountId = activeAccount.id;
    const timer = window.setInterval(async () => {
      try {
        await api.syncAccount(accountId);
        await reloadAccounts();
        if (folder === "Drafts") await loadDrafts();
        else if (viewMode === "traditional") await loadMessages(folder);
        else await loadThreads(folder);
      } catch {
        // 自动同步失败静默；用户可点「同步收件箱」查看错误原因
      }
    }, min * 60 * 1000);
    return () => window.clearInterval(timer);
  }, [settings?.syncIntervalMin, activeAccount?.id, folder, viewMode, reloadAccounts, loadDrafts, loadMessages, loadThreads]);

  // 后端实时同步（IMAP IDLE / 托盘 / 自动同步）推送的邮件变化：刷新列表并提示
  useEffect(() => {
    const offPromise = listen<MailSyncedEvent>("mail-synced", async (ev) => {
      const p = ev.payload;
      try {
        await reloadAccounts();
        if (p.accountId === liveRef.current.activeId) {
          await loadFolderData(liveRef.current.folder, liveRef.current.viewMode);
          await loadDrafts();
          if (p.added > 0) {
            showToast(`收到新邮件 ${p.added} 封 · ${p.result.message}`);
          } else if (p.removed > 0) {
            showToast(`服务器上已删除 ${p.removed} 封，已同步`);
          }
        }
      } catch {
        // 静默：下次操作会刷新
      }
    });
    return () => {
      void offPromise.then((un) => un());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 切换文件夹/账号时清空批量选择
  useEffect(() => {
    setSelectedIds(new Set());
  }, [folder, activeAccount?.id]);

  const clearThreadSelection = () => {
    setSelectedThreadId(null);
    setDetail(null);
  };
  const clearMsgSelection = () => {
    setSelectedMsgId(null);
    setMsgDetail(null);
  };

  const selectThread = async (id: number) => {
    lastThreadRef.current = id;
    setSelectedThreadId(id);
    try {
      const d = await api.getThread(id);
      setDetail(d);
      // getThread 会标记已读：刷新未读计数与账号统计
      await loadThreads(folder);
    } catch (e) {
      setDetail(null);
      setError(String(e));
    }
  };

  const selectMessage = async (id: number) => {
    setSelectedMsgId(id);
    setMsgBusy(true);
    try {
      const d = await api.getMessage(id);
      setMsgDetail(d);
      if (folder !== "Drafts") await loadMessages(folder);
    } catch (e) {
      setMsgDetail(null);
      setError(String(e));
    } finally {
      setMsgBusy(false);
    }
  };

  const changeView = async (next: ViewMode) => {
    if (next === viewMode) return;
    setViewMode(next);
    window.localStorage.setItem("maildesk.view", next);
    setError(null);
    if (next === "traditional") {
      const keepThread = detail?.id ?? null;
      if (keepThread != null) lastThreadRef.current = keepThread;
      await loadMessages(folder);
      if (detail && detail.messages.length > 0) {
        const last = detail.messages[detail.messages.length - 1];
        await selectMessage(last.index);
      } else {
        clearMsgSelection();
      }
      clearThreadSelection();
    } else {
      const tid = msgDetail?.threadId ?? lastThreadRef.current ?? detail?.id ?? null;
      clearMsgSelection();
      if (folder !== "Drafts") await loadThreads(folder);
      if (tid != null) await selectThread(tid);
    }
  };

  const switchFolder = async (f: FolderKey) => {
    if (f === folder) return;
    setFolder(f);
    setSearch("");
    clearThreadSelection();
    clearMsgSelection();
    await loadFolderData(f);
  };

  const switchAccount = async (id: number) => {
    if (activeAccount?.id === id) return;
    clearThreadSelection();
    clearMsgSelection();
    try {
      await api.switchAccount(id);
      setError(null);
      setFolder("INBOX");
      setSearch("");
      await reloadAccounts();
      await loadFolderData("INBOX");
      await loadDrafts();
    } catch (e) {
      setError(String(e));
    }
  };

  const refreshAfterAccountsChanged = async () => {
    const accs = await reloadAccounts();
    if (!accs.some((a) => a.active)) {
      clearThreadSelection();
      clearMsgSelection();
      setThreads([]);
      setMsgList([]);
      setDrafts([]);
      return;
    }
    await loadFolderData(folder);
  };

  const onAdded = async (acc: AccountInfo, msg: string) => {
    setModalOpen(false);
    setError(null);
    clearThreadSelection();
    clearMsgSelection();
    setFolder("INBOX");
    setSearch("");
    await reloadAccounts();
    await loadFolderData("INBOX");
    await loadDrafts();
    showToast(`${acc.email} 添加成功。${msg}`);
  };

  const syncNow = async () => {
    if (!activeAccount || syncing) return;
    setSyncing(true);
    try {
      const res = await api.syncAccount(activeAccount.id);
      setError(null);
      showToast(res.message);
      await reloadAccounts();
      await loadFolderData(folder);
    } catch (e) {
      setError(String(e));
    } finally {
      setSyncing(false);
    }
  };

  const loadOlder = async () => {
    if (loadingOlder || !activeAccount || activeAccount.demo) return;
    setLoadingOlder(true);
    try {
      const res = await api.loadOlderInbox();
      setError(null);
      showToast(res.message);
      await reloadAccounts();
      await loadFolderData(folder, viewMode);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoadingOlder(false);
    }
  };

  // ---------------- 批量选择操作（对话视图） ----------------
  const toggleSelect = (id: number, checked: boolean) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (checked) next.add(id);
      else next.delete(id);
      return next;
    });
  };

  const toggleSelectAll = () => {
    if (selectedIds.size > 0) setSelectedIds(new Set());
    else setSelectedIds(new Set(threads.map((t) => t.id)));
  };

  const bulkAction = async (action: "read" | "unread" | "archive" | "trash") => {
    const ids = Array.from(selectedIds).filter((id) => threads.some((t) => t.id === id));
    if (!ids.length) return;
    const labels = { read: "标为已读", unread: "标为未读", archive: "归档", trash: "移入垃圾箱" } as const;
    if (action === "trash" && !window.confirm(`将选中的 ${ids.length} 个对话移入垃圾箱？（会同步到服务器）`)) return;
    try {
      for (const id of ids) {
        if (action === "read") await api.setThreadRead(id, true);
        else if (action === "unread") await api.setThreadRead(id, false);
        else if (action === "archive") await api.archiveThread(id);
        else await api.trashThread(id);
      }
      setSelectedIds(new Set());
      if (ids.includes(selectedThreadId ?? -1)) clearThreadSelection();
      showToast(`已${labels[action]} ${ids.length} 个对话`);
      await loadThreads(folder);
      await reloadAccounts();
    } catch (e) {
      setError(String(e));
    }
  };

  const openCompose = async (kind: "new" | ReplyKind, messageIndex?: number, initialBody: string | null = null) => {
    if (!activeAccount) {
      setModalOpen(true);
      return;
    }
    try {
      const prefill = await api.composePrepare(kind, messageIndex ?? null);
      setCompose({ open: true, prefill, replyTo: messageIndex ?? null, draft: null, initialBody });
    } catch (e) {
      setError(String(e));
    }
  };

  const openDraft = async (id: number) => {
    if (!activeAccount) return;
    try {
      const d = await api.getDraft(id);
      let prefill: ComposePrefill | null = null;
      if (d.replyTo != null && ["reply", "replyAll", "forward"].includes(d.kind)) {
        try {
          prefill = await api.composePrepare(d.kind, d.replyTo);
        } catch {
          prefill = null;
        }
      }
      setCompose({ open: true, prefill, replyTo: d.replyTo, draft: d, initialBody: null });
    } catch (e) {
      setError(String(e));
    }
  };

  const closeCompose = () => {
    const wasEditingDraft = compose.draft != null;
    setCompose(EMPTY_COMPOSE);
    if (folder === "Drafts" || wasEditingDraft) loadDrafts();
  };

  const deleteDraftFromList = async (id: number) => {
    if (!window.confirm("删除此草稿？")) return;
    try {
      await api.deleteDraft(id);
      await loadDrafts();
      showToast("草稿已删除");
    } catch (e) {
      setError(String(e));
    }
  };

  const onSent = async (res: SendResult) => {
    setCompose(EMPTY_COMPOSE);
    setError(null);
    showToast(
      `已发送：${res.subject || "(无主题)"} → ${res.to.join(", ")}${
        res.cc.length ? "；抄送 " + res.cc.join(", ") : ""
      }`
    );
    // 在撰写窗里切换了发件账号：发送成功后自动切到该账号，便于在「已发送」/对话里看到刚发的邮件
    let switched = false;
    if (res.accountId !== activeAccount?.id) {
      try {
        await api.switchAccount(res.accountId);
        switched = true;
      } catch (e) {
        setError(String(e));
      }
    }
    await reloadAccounts();
    await loadDrafts();
    if (switched) {
      clearThreadSelection();
      clearMsgSelection();
    }
    if (viewMode === "traditional") {
      if (folder !== "Drafts") await loadMessages(folder);
      if (folder !== "Drafts") await selectMessage(res.savedId);
    } else {
      await loadThreads(folder);
      if (res.threadId != null) await selectThread(res.threadId);
    }
  };

  /** 就地回复：撤销窗口结束后真正发送（后端自动补收件人/主题/引用） */
  const quickReply = async (replyTo: number, body: string, draftId: number | null) => {
    const res = await api.sendMessage({
      accountId: null,
      kind: "reply",
      to: [],
      cc: [],
      bcc: [],
      subject: "",
      body,
      replyTo,
      attachments: [],
      draftId,
    });
    showToast(`回复已发送${res.subject ? "：" + res.subject : ""}`);
    await reloadAccounts();
    await loadDrafts();
    if (viewMode === "traditional") {
      if (folder !== "Drafts") await loadMessages(folder);
    } else {
      await loadThreads(folder);
      const tid = res.threadId ?? detail?.id ?? null;
      if (tid != null) await selectThread(tid);
    }
  };

  /** 就地回复「展开完整编辑器」：删除临时草稿并把已输入正文带进撰写弹窗 */
  const expandReply = async (replyTo: number, body: string, draftId: number | null) => {
    if (!activeAccount) {
      setModalOpen(true);
      return;
    }
    const prefill = await api.composePrepare("reply", replyTo);
    if (draftId != null) {
      try {
        await api.deleteDraft(draftId);
        await loadDrafts();
      } catch {
        // 删除临时草稿失败不阻断展开编辑器
      }
    }
    setCompose({ open: true, prefill, replyTo, draft: null, initialBody: body.trim() ? body : null });
  };

  // ---------------- 对话视图操作 ----------------
  const toggleStar = async () => {
    if (!detail) return;
    try {
      const starred = await api.toggleThreadStar(detail.id);
      setDetail({ ...detail, starred });
      await loadThreads(folder);
    } catch (e) {
      setError(String(e));
    }
  };

  const archiveThread = async () => {
    if (!detail) return;
    try {
      await api.archiveThread(detail.id);
      clearThreadSelection();
      showToast("已归档（移出收件箱）");
      await loadThreads(folder);
      await reloadAccounts();
    } catch (e) {
      setError(String(e));
    }
  };

  const trashThread = async () => {
    if (!detail) return;
    if (!window.confirm("将此对话移入垃圾箱？（会同步到服务器）")) return;
    try {
      await api.trashThread(detail.id);
      clearThreadSelection();
      showToast("已移入垃圾箱");
      await loadThreads(folder);
      await reloadAccounts();
    } catch (e) {
      setError(String(e));
    }
  };

  const markUnread = async () => {
    if (!detail) return;
    try {
      await api.setThreadRead(detail.id, false);
      clearThreadSelection();
      showToast("已标为未读");
      await loadThreads(folder);
    } catch (e) {
      setError(String(e));
    }
  };

  // ---------------- 传统视图操作 ----------------
  const toggleMsgStar = async (id: number) => {
    try {
      const starred = await api.toggleMessageStar(id);
      setMsgDetail((prev) => (prev && prev.id === id ? { ...prev, isStarred: starred } : prev));
      setMsgList((prev) => prev.map((m) => (m.id === id ? { ...m, isStarred: starred } : m)));
      setSelectedMsgId(id);
    } catch (e) {
      setError(String(e));
    }
  };

  /** 把发件人加入远程图片白名单（设置级），之后该发件人的邮件默认允许远程图片 */
  const allowSenderRemote = async (addr: string) => {
    const a = addr.trim().toLowerCase();
    if (!a.includes("@")) return;
    const cur = settings?.remoteAllowSenders ?? [];
    if (senderInAllowlist(a, cur)) {
      showToast(`${a} 已在远程图片白名单中`);
      return;
    }
    try {
      const next = await api.updateSettings({ remoteAllowSenders: [...cur, a] });
      setSettings(next);
      setError(null);
      showToast(`已允许来自 ${a} 的远程图片（可在 设置 → 邮件阅读 中移除）`);
    } catch (e) {
      setError(String(e));
    }
  };

  const setMsgRead = async (id: number, read: boolean) => {
    try {
      await api.setMessageRead(id, read);
      setMsgDetail((prev) => (prev && prev.id === id ? { ...prev, isRead: read } : prev));
      if (folder !== "Drafts") await loadMessages(folder);
      showToast(read ? "已标为已读" : "已标为未读");
    } catch (e) {
      setError(String(e));
    }
  };

  const trashMsg = async (id: number) => {
    if (!window.confirm("将这条邮件移入垃圾箱？（会同步到服务器）")) return;
    try {
      await api.trashMessage(id);
      clearMsgSelection();
      showToast("已移入垃圾箱");
      if (folder !== "Drafts") await loadMessages(folder);
      await reloadAccounts();
    } catch (e) {
      setError(String(e));
    }
  };

  const openThreadFromTraditional = async (threadId: number) => {
    setViewMode("conversation");
    window.localStorage.setItem("maildesk.view", "conversation");
    clearMsgSelection();
    await selectThread(threadId);
  };

  // ---------------- 搜索 ----------------
  const openSearchHit = async (hit: SearchHit) => {
    if (viewMode === "traditional") {
      await selectMessage(hit.messageId);
      return;
    }
    if (hit.threadId != null) {
      await selectThread(hit.threadId);
      return;
    }
    // 极端情况：消息尚未归属任何对话 → 用传统视图打开
    setViewMode("traditional");
    await selectMessage(hit.messageId);
  };

  // ---------------- 设置 ----------------
  const openSettings = async () => {
    await reloadSettings();
    setSettingsOpen(true);
  };

  const onSettingsSaved = (next: SettingsView) => {
    setSettings(next);
    setSettingsOpen(false);
    showToast("设置已保存");
  };

  const folderLabel = FOLDERS.find((f) => f.key === folder)?.label ?? folder;
  const showDraftsPane = folder === "Drafts" && !searchingNow;
  const msgAvatar = (m: MessageSummary) =>
    m.isMe
      ? { initial: "我", color: hashColor(m.fromAddress || "我") }
      : avatarFor(m.fromName, m.fromAddress || m.subject);
  const searchAvatar = (h: SearchHit) => {
    const pf = parseFrom(h.from || "");
    return avatarFor(pf.name || null, pf.address || h.subject || "?");
  };

  const renderMiddle = () => {
    if (searchingNow) {
      return (
        <section className="list-col">
          <div className="col-head">
            <span>搜索结果 · “{search.trim()}”</span>
            <span className="muted small">{searching ? "搜索中…" : `${searchHits.length} 条`}</span>
          </div>
          {searchHits.length === 0 ? (
            <div className="empty">
              <div>{searching ? "正在搜索本地索引…" : "没有匹配的邮件"}</div>
              <div className="muted small">本地全文搜索覆盖主题、正文与发件人（FTS5）</div>
            </div>
          ) : (
            <ul className="thread-list">
              {searchHits.map((h) => (
                <li
                  key={h.messageId}
                  className={`thread-item search-item ${selectedMsgId === h.messageId || selectedThreadId === h.threadId ? "active" : ""}`}
                  onClick={() => openSearchHit(h)}
                >
                  <span className="avatar" style={{ background: searchAvatar(h).color }}>
                    {searchAvatar(h).initial}
                  </span>
                  <div className="thread-main">
                    <div className="thread-row1">
                      <span className={`thread-subject ${!h.isRead ? "unread-strong" : ""}`}>
                        {h.subject || "(无主题)"}
                      </span>
                      <span className="thread-time">{fmtListTime(h.dateTimestamp)}</span>
                    </div>
                    <div className="thread-row2">
                      <span className="thread-snippet">{h.snippet || "（无正文摘要）"}</span>
                    </div>
                    <div className="thread-row3">
                      <span className="thread-participants">{h.from || "—"}</span>
                      <span className="folder-tag">{FOLDER_LABEL[h.folder] ?? h.folder}</span>
                      {h.isStarred && <span className="star">★</span>}
                      {!h.isRead && <span className="unread">未读</span>}
                    </div>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </section>
      );
    }

    if (folder === "Drafts") {
      return (
        <section className="list-col">
          <div className="col-head">
            <span>草稿列表</span>
            <span className="muted small">{drafts.length} 条</span>
          </div>
          {drafts.length === 0 ? (
            <div className="empty">
              <div>草稿箱暂无草稿</div>
              <div className="muted small">在「写邮件 / 回复」弹窗点「保存草稿」，即可稍后续写</div>
            </div>
          ) : (
            <ul className="thread-list">
              {drafts.map((d) => (
                <li key={d.id} className="thread-item draft-item" onClick={() => openDraft(d.id)}>
                  <span className="avatar draft-avatar">稿</span>
                  <div className="thread-main">
                    <div className="thread-row1">
                      <span className="thread-subject">{d.subject || "(无主题)"}</span>
                      <span className="thread-time">{fmtListTime(d.updatedAt)}</span>
                    </div>
                    <div className="thread-row2">
                      <span className="thread-snippet">{d.snippet || "（空白草稿）"}</span>
                      {d.attachmentCount > 0 && <span className="count-badge">{d.attachmentCount} 附件</span>}
                    </div>
                    <div className="thread-row3">
                      <span className="thread-participants">
                        收件人：{d.to.join(", ") || "（未填写）"}
                        {d.cc.length > 0 ? ` · 抄送 ${d.cc.join(", ")}` : ""}
                      </span>
                      <button
                        className="link-btn danger-link"
                        title="删除草稿"
                        onClick={(e) => {
                          e.stopPropagation();
                          deleteDraftFromList(d.id);
                        }}
                      >
                        删除
                      </button>
                    </div>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </section>
      );
    }

    if (viewMode === "traditional") {
      return (
        <section className="list-col">
          <div className="col-head">
            <span>邮件列表 · {folderLabel}</span>
            <span className="col-head-right">
              {folder === "INBOX" && activeAccount && !activeAccount.demo && (
                <button
                  className="btn btn-sm btn-outline"
                  onClick={() => void loadOlder()}
                  disabled={loadingOlder}
                  title="向服务器再取更早的 30 封邮件（不影响增量同步水位）"
                >
                  {loadingOlder ? "加载中…" : "加载更早"}
                </button>
              )}
              <span className="muted small">{msgList.length} 封</span>
            </span>
          </div>
          {msgList.length === 0 ? (
            <div className="empty">
              <div>{folderLabel}暂无邮件</div>
              {accounts.length === 0 && (
                <div className="muted small">添加邮箱账号后即可开始使用</div>
              )}
            </div>
          ) : (
            <ul className="thread-list">
              {msgList.map((m) => (
                <li
                  key={m.id}
                  className={`thread-item msg-item ${selectedMsgId === m.id ? "active" : ""} ${m.isRead ? "" : "is-unread"}`}
                  onClick={() => selectMessage(m.id)}
                >
                  <span className="avatar" style={{ background: msgAvatar(m).color }}>
                    {msgAvatar(m).initial}
                  </span>
                  <div className="thread-main">
                    <div className="thread-row1">
                      <span className="thread-sender">
                        {m.isMe ? "我" : displayNameFor(m.fromName, m.fromAddress).label}
                      </span>
                      <span className="thread-time">{fmtListTime(m.dateTimestamp)}</span>
                    </div>
                    <div className="thread-row2">
                      <span className={`thread-snippet msg-subject-line ${m.isRead ? "" : "unread-strong"}`}>
                        {m.subject || "(无主题)"}
                      </span>
                    </div>
                    <div className="thread-row3">
                      <span className="thread-snippet">{m.snippet || "（无正文摘要）"}</span>
                      {m.hasAttachments && <span className="mini-pill">附件</span>}
                      {m.isStarred && <span className="star">★</span>}
                      {!m.isRead && <span className="unread">未读</span>}
                    </div>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </section>
      );
    }

    return (
      <section className="list-col">
        <div className="col-head">
          <span>
            {folder === "INBOX" && threads.length > 0 && (
              <label className="select-all" title="全选 / 取消全选">
                <input
                  type="checkbox"
                  checked={selectedIds.size > 0}
                  onChange={toggleSelectAll}
                />
              </label>
            )}
            对话列表 · {folderLabel}
          </span>
          <span className="col-head-right">
            {folder === "INBOX" && activeAccount && !activeAccount.demo && (
              <button
                className="btn btn-sm btn-outline"
                onClick={() => void loadOlder()}
                disabled={loadingOlder}
                title="向服务器再取更早的 30 封邮件（不影响增量同步水位）"
              >
                {loadingOlder ? "加载中…" : "加载更早"}
              </button>
            )}
            <span className="muted small">{threads.length} 条</span>
          </span>
        </div>
        {selectedIds.size > 0 && (
          <div className="bulk-bar">
            <span>已选 {selectedIds.size} 个</span>
            <button className="btn btn-sm" onClick={() => void bulkAction("read")}>标为已读</button>
            <button className="btn btn-sm" onClick={() => void bulkAction("unread")}>标为未读</button>
            <button className="btn btn-sm" onClick={() => void bulkAction("archive")}>归档</button>
            <button className="btn btn-sm btn-danger" onClick={() => void bulkAction("trash")}>删除</button>
            <button className="btn btn-sm btn-ghost" onClick={() => setSelectedIds(new Set())}>取消</button>
          </div>
        )}
        {threads.length === 0 ? (
          <div className="empty">
            <div>{folderLabel}暂无对话</div>
            {accounts.length === 0 && (
              <div className="muted small">添加邮箱账号后即可开始使用</div>
            )}
          </div>
        ) : (
          <ul className="thread-list">
            {threads.map((t) => {
              const av = avatarFor(t.latestFrom, t.latestFromAddress);
              const myEmail = (activeAccount?.email ?? "").toLowerCase();
              const peer = t.participants.find((p) => p.toLowerCase() !== myEmail);
              const peerName = peer ? displayNameFor(null, peer).label : "";
              const senderLine = t.latestFromIsMe ? (peerName ? `我 → ${peerName}` : "我") : av.label;
              return (
                <li
                  key={t.id}
                  className={`thread-item ${selectedThreadId === t.id ? "active" : ""} ${selectedIds.has(t.id) ? "selected" : ""}`}
                  onClick={() => selectThread(t.id)}
                >
                  {folder === "INBOX" && (
                    <input
                      type="checkbox"
                      className="thread-check"
                      checked={selectedIds.has(t.id)}
                      onClick={(e) => e.stopPropagation()}
                      onChange={(e) => toggleSelect(t.id, e.target.checked)}
                      aria-label="选择对话"
                    />
                  )}
                  <span className="avatar" style={{ background: av.color }}>
                    {av.initial}
                  </span>
                  <div className="thread-main">
                    <div className="thread-row1">
                      <span className={`thread-sender ${t.unreadCount > 0 ? "unread-strong" : ""}`}>
                        {senderLine}
                      </span>
                      <span className="thread-time">{fmtListTime(t.latest)}</span>
                    </div>
                    <div className="thread-row2">
                      <span className={`thread-subject ${t.unreadCount > 0 ? "unread-strong" : ""}`}>
                        {t.subject || "(无主题)"}
                      </span>
                    </div>
                    <div className="thread-row3">
                      <span className="thread-snippet">{t.snippet || "（无正文摘要）"}</span>
                      {t.messageCount > 1 && <span className="thread-count">{t.messageCount} 封</span>}
                      {t.starred && <span className="star">★</span>}
                      {t.unreadCount > 0 && <span className="unread">{t.unreadCount}</span>}
                    </div>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </section>
    );
  };

  const renderRight = () => {
    if (showDraftsPane) {
      return (
        <section className="conv-col empty-col">
          <div className="empty big">
            <div className="empty-glyph">✎</div>
            <div>草稿保存在本地，发送成功后自动移除</div>
            <div className="muted small">
              点击左侧草稿继续撰写；或点击右上角「写邮件」开始新邮件
            </div>
          </div>
        </section>
      );
    }
    if (accounts.length === 0) {
      return (
        <section className="conv-col empty-col">
          <div className="welcome">
            <div className="empty-glyph">✉</div>
            <h2>像看聊天记录一样读邮件</h2>
            <p className="muted">
              对话式邮箱把邮件往来还原成聊天式时间线，自动剥离引用、签名与免责声明。
            </p>
            <div className="welcome-actions">
              <button className="btn btn-primary" onClick={() => setModalOpen(true)}>
                ＋ 添加邮箱账号
              </button>
            </div>
            <p className="muted small">
              支持 QQ / 163 / Gmail / Outlook 等常见邮箱；邮件缓存在本机，凭据经系统加密保存，
              HTML 正文在禁用脚本的沙箱中安全渲染。
            </p>
          </div>
        </section>
      );
    }
    if (viewMode === "traditional") {
      return (
        <TraditionalView
          detail={msgDetail}
          busy={msgBusy}
          defaultAllowRemote={
            settings?.remoteImages === "allow" ||
            (!!msgDetail && senderInAllowlist(msgDetail.fromAddress, settings?.remoteAllowSenders))
          }
          onAllowSender={allowSenderRemote}
          onReply={(kind, id) => openCompose(kind, id)}
          onToggleStar={toggleMsgStar}
          onSetRead={setMsgRead}
          onTrash={trashMsg}
          onOpenThread={openThreadFromTraditional}
          translateEnabled={settings?.translateEnabled ?? false}
          nightSoften={settings?.theme === "dark" && !!settings?.htmlNightSoften}
        />
      );
    }
    return (
      <ConversationView
        detail={detail}
        onReply={(kind, msg) => openCompose(kind, msg.index)}
        onQuickReply={quickReply}
        onExpandReply={expandReply}
        onToggleStar={toggleStar}
        onArchive={archiveThread}
        onTrash={trashThread}
        onMarkUnread={markUnread}
        remoteImages={settings?.remoteImages ?? "block"}
        remoteAllowSenders={settings?.remoteAllowSenders ?? []}
        onAllowSender={allowSenderRemote}
        translateEnabled={settings?.translateEnabled ?? false}
        nightSoften={settings?.theme === "dark" && !!settings?.htmlNightSoften}
        accountEmail={activeAccount?.email ?? null}
        onDraftChanged={() => void loadDrafts()}
      />
    );
  };

  // 键盘快捷键（输入框/弹窗/搜索状态下不触发）
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement | null;
      if (
        el &&
        (el.tagName === "INPUT" ||
          el.tagName === "TEXTAREA" ||
          el.tagName === "SELECT" ||
          el.isContentEditable)
      ) {
        return;
      }
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      if (modalOpen || settingsOpen || compose.open) return;
      if (e.key === "/") {
        e.preventDefault();
        searchInputRef.current?.focus();
        return;
      }
      if (searchingNow || folder === "Drafts") return;

      const nav = (listIds: number[], current: number | null, open: (id: number) => void) => {
        if (!listIds.length) return;
        let idx = current == null ? -1 : listIds.indexOf(current);
        if (idx < 0) idx = e.key === "k" ? 0 : -1;
        const next = e.key === "j" ? Math.min(listIds.length - 1, idx + 1) : Math.max(0, idx - 1);
        open(listIds[next]);
      };

      if (viewMode === "traditional") {
        if (e.key === "j" || e.key === "k") {
          e.preventDefault();
          nav(msgList.map((m) => m.id), selectedMsgId, (id) => void selectMessage(id));
        } else if (e.key === "s" && msgDetail) {
          e.preventDefault();
          void toggleMsgStar(msgDetail.id);
        } else if (e.key === "u" && msgDetail) {
          e.preventDefault();
          void setMsgRead(msgDetail.id, false);
        } else if (e.key === "r" && msgDetail) {
          e.preventDefault();
          void openCompose("reply", msgDetail.id);
        }
        return;
      }
      if (e.key === "j" || e.key === "k") {
        e.preventDefault();
        nav(threads.map((t) => t.id), selectedThreadId, (id) => void selectThread(id));
      } else if (e.key === "s" && detail) {
        e.preventDefault();
        void toggleStar();
      } else if (e.key === "a" && detail) {
        e.preventDefault();
        void archiveThread();
      } else if (e.key === "u" && detail) {
        e.preventDefault();
        void markUnread();
      } else if (e.key === "r" && detail && detail.messages.length > 0) {
        e.preventDefault();
        const last = detail.messages[detail.messages.length - 1];
        void openCompose("reply", last.index);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    threads,
    msgList,
    detail,
    msgDetail,
    viewMode,
    folder,
    searchingNow,
    modalOpen,
    settingsOpen,
    compose.open,
    selectedThreadId,
    selectedMsgId,
    activeAccount?.id,
  ]);

  return (
    <div className="app">
      <header className="topbar">
        <div className="topbar-left">
          <div className="brand">
            <span className="brand-mark">✉</span>
            <span className="brand-name">对话式邮箱</span>
            <span className="stage-pill">0.4.1 测试版</span>
          </div>
          <div className="layout-toggles" role="group" aria-label="面板显示">
            <button
              type="button"
              className={`btn btn-sm toggle-btn ${!sidebarHidden ? "active" : ""}`}
              onClick={() => setSidebarHidden((v) => !v)}
              title={sidebarHidden ? "显示左侧栏" : "隐藏左侧栏（给阅读区更多宽度）"}
              aria-pressed={!sidebarHidden}
            >
              侧栏
            </button>
            <button
              type="button"
              className={`btn btn-sm toggle-btn ${!listHidden ? "active" : ""}`}
              onClick={() => setListHidden((v) => !v)}
              title={listHidden ? "显示会话列表" : "隐藏会话列表（给阅读区更多宽度）"}
              aria-pressed={!listHidden}
            >
              列表
            </button>
          </div>
        </div>
        <div className="topbar-actions">
          <div className="seg" title="对话视图 ↔ 传统视图（共享同一份本地数据）">
            <button
              className={`seg-btn ${viewMode === "conversation" ? "active" : ""}`}
              onClick={() => changeView("conversation")}
            >
              对话视图
            </button>
            <button
              className={`seg-btn ${viewMode === "traditional" ? "active" : ""}`}
              onClick={() => changeView("traditional")}
            >
              传统视图
            </button>
          </div>
          <button className="btn btn-primary" onClick={() => openCompose("new")} title="写新邮件">
            写邮件
          </button>
          <button className="btn" onClick={openSettings} title="设置（外观 / 远程图片 / 同步频率 / 签名 / 账号 / 存储 / 关于）">
            设置
          </button>
        </div>
      </header>

      <div className={`main ${sidebarHidden ? "no-side" : ""} ${listHidden ? "no-list" : ""}`}>
        <aside className="sidebar">
          <div className="side-section search-section">
            <div className="search-box">
              <span className="search-ico" aria-hidden="true">⌕</span>
              <input
                ref={searchInputRef}
                className="search-input"
                placeholder="搜索邮件"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                aria-label="搜索邮件"
              />
              {search && (
                <button
                  type="button"
                  className="icon-btn search-clear"
                  onClick={() => {
                    setSearch("");
                    searchInputRef.current?.focus();
                  }}
                  title="清空搜索（退出搜索）"
                  aria-label="清空搜索"
                >
                  ×
                </button>
              )}
              <button
                type="button"
                className={`icon-btn search-help-btn ${helpOpen ? "active" : ""}`}
                onClick={() => setHelpOpen((v) => !v)}
                title="搜索语法与快捷键"
                aria-label="搜索语法与快捷键"
                aria-expanded={helpOpen}
              >
                ?
              </button>
            </div>
            {helpOpen && (
              <div className="search-help" role="note">
                <div className="search-help-title">搜索语法</div>
                <div className="search-help-row">
                  <code>from:</code> 发件人 · <code>subject:</code> 主题 · <code>has:attachment</code> 带附件
                </div>
                <div className="search-help-row">
                  <code>is:unread</code> · <code>is:read</code> · <code>is:starred</code> · <code>before:2026-12-31</code> · <code>after:…</code>
                </div>
                <div className="search-help-row">引号短语整体匹配，如 <code>"Q1 budget"</code></div>
                <div className="search-help-title">快捷键</div>
                <div className="search-help-row">
                  <code>j</code>/<code>k</code> 切换 · <code>r</code> 回复 · <code>s</code> 星标 · <code>a</code> 归档 · <code>u</code> 未读 · <code>/</code> 搜索
                </div>
              </div>
            )}
          </div>
          <div className="side-section">
            <div className="side-title">账号</div>
            {accounts.length === 0 && <div className="hint">还没有账号</div>}
            <ul className="account-list">
              {accounts.map((a) => (
                <li
                  key={a.id}
                  className={`account-item ${a.active ? "active" : ""}`}
                  onClick={() => switchAccount(a.id)}
                  title={a.active ? "当前账号" : "点击切换账号"}
                >
                  <span className="avatar sm" style={{ background: hashColor(a.email) }}>
                    {initialOf(a.email)}
                  </span>
                  <span className="account-meta">
                    <span className="account-email">{a.email}</span>
                    <span className="account-sub">
                      {a.provider}
                      {a.authKind === "oauth2" ? " · OAuth2" : ""}
                      {a.demo ? " · 演示" : ""} · {a.threadCount} 对话
                    </span>
                  </span>
                </li>
              ))}
            </ul>
            <button className="btn btn-block" onClick={() => setModalOpen(true)}>
              ＋ 添加账号
            </button>
            {activeAccount && (
              <button
                className="btn btn-block btn-sm"
                onClick={syncNow}
                disabled={syncing || activeAccount.demo}
                title={
                  activeAccount.demo
                    ? "演示账号没有 IMAP 服务器，不能同步"
                    : "增量同步收件箱：只拉取新邮件并同步远端删除（首次同步建立水位，取最近 30 封；也按设置的频率自动同步）"
                }
              >
                {syncing ? "同步中…" : "⟳ 同步收件箱"}
              </button>
            )}
          </div>

          <div className="side-section">
            <div className="side-title">文件夹</div>
            <ul className="folder-list">
              {FOLDERS.map((f) => (
                <li
                  key={f.key}
                  className={`folder-item ${folder === f.key ? "active" : ""}`}
                  onClick={() => switchFolder(f.key)}
                  title={`查看${f.label}`}
                >
                  <span className="folder-dot" />
                  {f.label}
                  {f.key === "INBOX" && activeAccount && (
                    <span className="count">{activeAccount.threadCount}</span>
                  )}
                  {f.key === "Drafts" && drafts.length > 0 && (
                    <span className="count">{drafts.length}</span>
                  )}
                </li>
              ))}
            </ul>
          </div>

        </aside>

        {renderMiddle()}

        {renderRight()}
      </div>

      {error && (
        <div className="banner error" onClick={() => setError(null)} title="点击关闭">
          {error}
        </div>
      )}
      {toast && <div className="banner toast">{toast}</div>}

      <AddAccountModal open={modalOpen} onClose={() => setModalOpen(false)} onAdded={onAdded} />
      <ComposeModal
        open={compose.open}
        prefill={compose.prefill}
        replyTo={compose.replyTo}
        draft={compose.draft}
        accounts={accounts}
        activeAccount={activeAccount}
        globalSignature={settings?.signature ?? ""}
        initialBody={compose.initialBody}
        onClose={closeCompose}
        onSent={onSent}
        onDraftChanged={() => void loadDrafts()}
      />
      <SettingsModal
        open={settingsOpen}
        settings={settings}
        accounts={accounts}
        onClose={() => setSettingsOpen(false)}
        onSaved={onSettingsSaved}
        onAccountsChanged={async () => {
          clearThreadSelection();
          clearMsgSelection();
          await refreshAfterAccountsChanged();
        }}
      />
    </div>
  );
}
