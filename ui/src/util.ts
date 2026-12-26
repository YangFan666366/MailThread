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
