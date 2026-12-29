export const AVATAR_PALETTE = [
  "#5b6cf9",
  "#e07a5f",
  "#3d9970",
  "#c8553d",
  "#7c5cff",
  "#2a9d8f",
  "#b56576",
  "#457b9d",
  "#8d6e63",
  "#6c757d",
];

export function hashColor(s: string): string {
  let h = 0;
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) | 0;
  return AVATAR_PALETTE[Math.abs(h) % AVATAR_PALETTE.length];
}

export function initialOf(s: string): string {
  const t = s.trim();
  if (!t) return "?";
  const local = t.includes("@") ? t.split("@")[0] : t;
  return local.slice(0, 1).toUpperCase();
}

export function prettyNameOf(addr: string): string {
  const local = (addr.split("@")[0] ?? addr).replace(/[._-]+/g, " ");
  return local.replace(/\b\w/g, (c) => c.toUpperCase());
}

export function fmtListTime(ts: number | null): string {
  if (!ts) return "";
  const d = new Date(ts * 1000);
  const now = new Date();
  const sameDay = d.toDateString() === now.toDateString();
  const pad = (n: number) => String(n).padStart(2, "0");
  if (sameDay) return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  const sameYear = d.getFullYear() === now.getFullYear();
  return sameYear
    ? `${d.getMonth() + 1}/${d.getDate()}`
    : `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()}`;
}

export function fmtFullTime(ts: number | null, dateStr?: string | null): string {
  if (dateStr) {
    const d = new Date(dateStr);
    if (!Number.isNaN(d.getTime())) {
      const pad = (n: number) => String(n).padStart(2, "0");
      return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
    }
  }
  if (!ts) return "";
  const d = new Date(ts * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function humanSize(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/** 文件 → base64（不含 dataURL 前缀）。 */
export function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const s = String(reader.result ?? "");
      const i = s.indexOf(",");
      resolve(i >= 0 ? s.slice(i + 1) : s);
    };
    reader.onerror = () => reject(reader.error ?? new Error("读取文件失败"));
    reader.readAsDataURL(file);
  });
}

/** 收件人输入框按逗号/分号/换行拆分。 */
export function splitAddrs(s: string): string[] {
  return s
    .split(/[,;，；\n]+/)
    .map((x) => x.trim())
    .filter(Boolean);
}

/** 发件人是否命中远程图片白名单：完整地址、@域名 或 纯域名。 */
export function senderInAllowlist(fromAddress: string, allow: string[] | undefined): boolean {
  const addr = (fromAddress || "").trim().toLowerCase();
  if (!addr.includes("@") || !allow || allow.length === 0) return false;
  const domain = addr.split("@")[1];
  return allow.some((raw) => {
    const e = raw.trim().toLowerCase();
    if (!e) return false;
    if (e.includes("@") && !e.startsWith("@")) return e === addr;
    const d = e.startsWith("@") ? e.slice(1) : e;
    return d === domain;
  });
}

/**
 * 发件人显示名安全提示：显示名里若包含另一个邮箱地址（且与真实 From 地址不同），
 * 可能是仿冒/钓鱼；返回提示文案，否则返回 null。
 */
export function senderWarning(fromName: string | null | undefined, fromAddress: string): string | null {
  const name = (fromName ?? "").trim();
  if (!name) return null;
  const m = name.match(/[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}/i);
  if (!m) return null;
  const inName = m[0].toLowerCase();
  const actual = (fromAddress ?? "").trim().toLowerCase();
  if (!actual || inName === actual) return null;
  return `显示名中包含另一个邮箱地址 ${m[0]}，实际发件地址为 ${fromAddress}，请谨慎核实后再回复或点击链接。`;
}

const NOREPLY_LOCAL = /^(no[-_.]?reply|do[-_.]?not[-_.]?reply|donotreply|mailer[-_.]?daemon|bounces?|notifications?|notify|auto[-_.]?reply|postmaster)([+._-].*)?$/i;
const DOMAIN_PREFIX = /^(www|mail|email|e|m|smtp|mx|reply|no-reply)\./i;

/**
 * 发件人展示名（会话卡片 / 头像用）：
 * - 有正常显示名（不是 noreply 类占位、也不是地址本身）→ 用显示名；
 * - 显示名缺失或是 noreply / no-reply 之类 → 回退为域名主体（如 github.com），避免满屏 "noreply"；
 * - 其余 → 地址本地部（首字母大写、分隔符转空格）。
 * key 始终优先用完整邮箱地址，作为头像配色哈希，避免不同地址同名同色。
 */
export function displayNameFor(
  name: string | null | undefined,
  address: string | null | undefined
): { label: string; key: string } {
  const n = (name ?? "").trim();
  const addr = (address ?? "").trim().toLowerCase();
  if (!addr) return { label: n || "未知发件人", key: n || "?" };
  const at = addr.lastIndexOf("@");
  const local = at >= 0 ? addr.slice(0, at) : addr;
  const domain = at >= 0 ? addr.slice(at + 1) : "";
  const nLower = n.toLowerCase();
  const placeholder =
    !n ||
    NOREPLY_LOCAL.test(n) ||
    nLower === local ||
    nLower === addr ||
    (!!domain && nLower === domain);
  if (!placeholder) return { label: n, key: addr };
  if (NOREPLY_LOCAL.test(local) && domain) {
    const host = domain.replace(DOMAIN_PREFIX, "");
    return { label: host, key: addr };
  }
  return { label: local ? prettyNameOf(addr) : domain || "未知发件人", key: addr };
}

/** 头像：首字按展示名生成，配色按发件地址哈希。 */
export function avatarFor(
  name: string | null | undefined,
  address: string | null | undefined
): { label: string; initial: string; color: string } {
  const { label, key } = displayNameFor(name, address);
  return { label, initial: initialOf(label), color: hashColor(key) };
}

/** 夜间柔化：仅在开关开启且深色主题下向文档注入样式；html 反色 + 图片/视频二次反色保持原色。 */
export function applyNightSoften(doc: string, on: boolean): string {
  if (!on) return doc;
  const css =
    "<style>html{background:#12151c !important}body{filter:invert(1) hue-rotate(180deg);background:#fff}img,video,picture,canvas{filter:invert(1) hue-rotate(180deg)}</style>";
  const i = doc.indexOf("</head>");
  return i >= 0 ? doc.slice(0, i) + css + doc.slice(i) : css + doc;
}

/** 解析 "显示名 <地址>" / "地址" 形式的发件人字符串。 */
export function parseFrom(s: string): { name: string; address: string } {
  const t = (s ?? "").trim();
  const m = t.match(/^(.*?)\s*<([^<>]+)>$/);
  if (m) return { name: m[1].replace(/^["']|["']$/g, "").trim(), address: m[2].trim() };
  return { name: "", address: t };
}
