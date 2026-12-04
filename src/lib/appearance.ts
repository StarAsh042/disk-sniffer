/** 外观设置：着色方法预设 + 自定义基色 + 文件类型配色（全局，localStorage 持久化） */

import { hexToHsl, type Hsl } from "./color";

export type ColorMethod = "sniffer" | "multicolor" | "custom";

/** 一条文件类型配色：名称 + 匹配的后缀 + 颜色 */
export interface TypeColor {
  name: string;
  /** 小写、不带点，如 ["jpg", "png"] */
  extensions: string[];
  /** #rrggbb */
  color: string;
}

export interface Appearance {
  method: ColorMethod;
  /** 自定义基色（method === "custom" 时生效），HSL hue 0–360 */
  customHue: number;
  /** 文件类型配色：命中后缀的文件方块使用对应颜色 */
  typeColors: TypeColor[];
}

const KEY = "dsniffer.appearance";

export const DEFAULT_TYPE_COLORS: TypeColor[] = [
  {
    name: "图片",
    extensions: ["jpg", "jpeg", "png", "gif", "webp", "bmp", "svg", "heic", "tif", "tiff", "avif"],
    color: "#e0913d",
  },
  {
    name: "视频",
    extensions: ["mp4", "mkv", "mov", "avi", "wmv", "flv", "webm", "m4v", "ts", "rmvb"],
    color: "#a869d8",
  },
  {
    name: "音频",
    extensions: ["mp3", "flac", "wav", "aac", "ogg", "m4a", "wma", "opus"],
    color: "#3dbfa5",
  },
  {
    name: "文档",
    extensions: ["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md", "epub", "csv"],
    color: "#d9c04a",
  },
  {
    name: "压缩包",
    extensions: ["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "iso", "tgz"],
    color: "#d95757",
  },
  {
    name: "程序",
    extensions: ["exe", "msi", "bat", "cmd", "com", "dll", "sys", "apk", "appx"],
    color: "#5aa9e6",
  },
];

/** 每次返回全新的默认值副本：设置对象会被就地修改，不能与常量共享数组 */
export function defaultAppearance(): Appearance {
  return {
    method: "sniffer",
    customHue: 205,
    typeColors: DEFAULT_TYPE_COLORS.map((t) => ({ ...t, extensions: [...t.extensions] })),
  };
}

/** 把输入框里的文本拆成后缀列表：空白/逗号/分号分隔，去掉前导点并转小写 */
export function splitExtensions(text: string): string[] {
  return text
    .split(/[\s,，;；]+/)
    .map((s) => s.trim().replace(/^\.+/, "").toLowerCase())
    .filter(Boolean);
}

function sanitizeTypeColors(raw: unknown): TypeColor[] {
  if (!Array.isArray(raw)) return defaultAppearance().typeColors;
  const out: TypeColor[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const o = item as Record<string, unknown>;
    const extensions = Array.isArray(o.extensions)
      ? o.extensions.filter((e): e is string => typeof e === "string").map((e) => e.toLowerCase())
      : [];
    const color = typeof o.color === "string" && hexToHsl(o.color) ? o.color : "#4da3ff";
    out.push({ name: typeof o.name === "string" ? o.name : "", extensions, color });
  }
  return out;
}

export function loadAppearance(): Appearance {
  try {
    const raw = localStorage.getItem(KEY);
    if (!raw) return defaultAppearance();
    const parsed = JSON.parse(raw) as Partial<Appearance>;
    const method = (["sniffer", "multicolor", "custom"] as const).includes(
      parsed.method as ColorMethod,
    )
      ? (parsed.method as ColorMethod)
      : "sniffer";
    return {
      method,
      customHue: Number(parsed.customHue ?? 205),
      // 旧版本没有这一项：回落到默认类型配色
      typeColors: sanitizeTypeColors(parsed.typeColors),
    };
  } catch {
    return defaultAppearance();
  }
}

export function saveAppearance(a: Appearance): void {
  try {
    localStorage.setItem(KEY, JSON.stringify(a));
  } catch {
    /* 忽略 */
  }
}

/**
 * 按着色方法计算方块颜色（HSL）：
 * - sniffer：单色渐变（青蓝，明度随大小变化，深度微调色相）
 * - multicolor：按深度多彩
 * - custom：自定义基色（明度仍随大小变化）
 */
export function blockColor(
  a: Appearance,
  depth: number,
  share: number,
  kind: "dir" | "file",
): { h: number; s: number; l: number } {
  const t = Math.min(1, Math.sqrt(Math.max(0, share)));
  const fileDim = kind === "file" ? -4 : 0;
  if (a.method === "sniffer") {
    return { h: 205 - (depth % 3) * 8, s: 46, l: 14 + 38 * t + fileDim };
  }
  if (a.method === "custom") {
    return { h: a.customHue, s: 45, l: 14 + 36 * t + fileDim };
  }
  const hues = [210, 186, 262, 152, 28, 328];
  return { h: hues[depth % hues.length], s: kind === "dir" ? 46 : 38, l: 16 + 24 * t + fileDim };
}

/** 后缀 → 类型颜色的查找表；同一后缀被多个类型命中时，靠前的类型优先 */
export function extensionColors(a: Appearance): Map<string, Hsl> {
  const m = new Map<string, Hsl>();
  for (const t of a.typeColors) {
    const c = hexToHsl(t.color);
    if (!c) continue;
    for (const ext of t.extensions) if (!m.has(ext)) m.set(ext, c);
  }
  return m;
}

/** 取文件名的小写后缀（不带点）；没有后缀返回空串 */
export function fileExt(name: string): string {
  const i = name.lastIndexOf(".");
  return i > 0 && i < name.length - 1 ? name.slice(i + 1).toLowerCase() : "";
}
