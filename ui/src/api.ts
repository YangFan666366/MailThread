import { invoke } from "@tauri-apps/api/core";
import type {
  AccountInfo,
  AddAccountInput,
  AddAccountOAuthInput,
  AttachmentPayload,
  ComposePrefill,
  DraftInput,
  DraftSummary,
  DraftView,
  MessageDetail,
  MessageSummary,
  OAuthPollResult,
  OAuthStartParams,
  OAuthStartResult,
  ProviderInfo,
  SearchHit,
  SendInput,
  SendResult,
  SettingsPatch,
  SettingsView,
  SyncResult,
  ThreadDetail,
  ThreadSummary,
  TokenSet,
  TranslationResult,
  TranslationStatus,
  LoadOlderResult,
  UpdateAccountInput,
  BackupResult,
} from "./types";

export const api = {
  detectProvider: (email: string) => invoke<ProviderInfo>("detect_provider", { email }),
  listAccounts: () => invoke<AccountInfo[]>("list_accounts"),
  switchAccount: (id: number) => invoke<void>("switch_account", { id }),
  deleteAccount: (id: number) => invoke<void>("delete_account", { id }),
  updateAccount: (input: UpdateAccountInput) =>
    invoke<AccountInfo>("update_account", { input }),
  listThreads: (folder: string) => invoke<ThreadSummary[]>("list_threads", { folder }),
  getThread: (id: number) => invoke<ThreadDetail>("get_thread", { id }),
  getAttachment: (threadId: number, messageIndex: number, attachmentIndex: number) =>
    invoke<AttachmentPayload>("get_attachment", { threadId, messageIndex, attachmentIndex }),
  /** 弹出系统原生「另存为」对话框保存附件；返回保存路径，取消返回 null */
  saveAttachment: (messageId: number, attachmentIndex: number) =>
    invoke<string | null>("save_attachment", { messageId, attachmentIndex }),
  addAccount: (input: AddAccountInput) =>
    invoke<AccountInfo>("add_account", {
      email: input.email,
      password: input.password,
      displayName: input.displayName ?? null,
      imapHost: input.imapHost ?? null,
      imapPort: input.imapPort ?? null,
      tls: input.tls ?? null,
      smtpHost: input.smtpHost ?? null,
      smtpPort: input.smtpPort ?? null,
    }),
  composePrepare: (kind: string, messageIndex?: number | null) =>
    invoke<ComposePrefill>("compose_prepare", { kind, messageIndex: messageIndex ?? null }),
  sendMessage: (input: SendInput) => invoke<SendResult>("send_message", { input }),
  toggleThreadStar: (id: number) => invoke<boolean>("toggle_thread_star", { id }),
  setThreadRead: (id: number, read: boolean) => invoke<void>("set_thread_read", { id, read }),
  archiveThread: (id: number) => invoke<void>("archive_thread", { id }),
  trashThread: (id: number) => invoke<void>("trash_thread", { id }),
  oauthStart: (p: OAuthStartParams) => invoke<OAuthStartResult>("oauth_start", { ...p }),
  oauthPoll: (flowState: string) => invoke<OAuthPollResult>("oauth_poll", { flowState }),
  oauthComplete: (flowState: string) => invoke<TokenSet>("oauth_complete", { flowState }),
  addAccountOAuth: (p: AddAccountOAuthInput) => invoke<AccountInfo>("add_account_oauth", { ...p }),
  refreshOauthToken: (accountId?: number | null) =>
    invoke<void>("refresh_oauth_token", { accountId: accountId ?? null }),

  // ---------------------------- S3 ----------------------------
  searchMessages: (query: string, limit?: number) =>
    invoke<SearchHit[]>("search_messages", { query, limit: limit ?? null }),
  listMessages: (folder: string) => invoke<MessageSummary[]>("list_messages", { folder }),
  getMessage: (id: number) => invoke<MessageDetail>("get_message", { id }),
  toggleMessageStar: (id: number) => invoke<boolean>("toggle_message_star", { id }),
  setMessageRead: (id: number, read: boolean) =>
    invoke<void>("set_message_read", { id, read }),
  trashMessage: (id: number) => invoke<void>("trash_message", { id }),
  getSettings: () => invoke<SettingsView>("get_settings"),
  updateSettings: (patch: SettingsPatch) => invoke<SettingsView>("update_settings", { patch }),
  saveDraft: (input: DraftInput) => invoke<DraftView>("save_draft", { input }),
  listDrafts: () => invoke<DraftSummary[]>("list_drafts"),
  getDraft: (id: number) => invoke<DraftView>("get_draft", { id }),
  deleteDraft: (id: number) => invoke<void>("delete_draft", { id }),
  syncAccount: (accountId?: number | null) =>
    invoke<SyncResult>("sync_account", { accountId: accountId ?? null }),
  loadOlderInbox: () => invoke<LoadOlderResult>("load_older_inbox"),
  backupData: () => invoke<BackupResult | null>("backup_data"),
  openDataDir: () => invoke<string>("open_data_dir"),
  translationStatus: () => invoke<TranslationStatus>("translation_status"),
  downloadTranslationModel: () =>
    invoke<TranslationStatus>("download_translation_model"),
  deleteTranslationModel: () =>
    invoke<TranslationStatus>("delete_translation_model"),
  clearTranslationCache: () => invoke<number>("clear_translation_cache"),
  translateMessage: (messageId: number) =>
    invoke<TranslationResult>("translate_message", { messageId }),
};
