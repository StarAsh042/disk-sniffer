/** 颜色换算：选色器与方块着色共用（HEX ↔ HSV / HSL）。 */

export interface Hsv {
  /** 色相 0–360 */
  h: number;
  /** 饱和度 0–1 */
  s: number;
  /** 明度 0–1 */
  v: number;
}

export interface Hsl {
  /** 色相 0–360 */
  h: number;
  /** 饱和度 0–100 */
  s: number;
  /** 亮度 0–100 */
  l: number;
}

const HEX_RE = /^#?([0-9a-f]{3}|[0-9a-f]{6})$/i;

/** 解析 #rgb / #rrggbb，各分量归一化到 0–1；格式不合法返回 null */
export function parseHex(hex: string): { r: number; g: number; b: number } | null {
  const m = HEX_RE.exec(hex.trim());
  if (!m) return null;
  let s = m[1];
  if (s.length === 3) s = s[0] + s[0] + s[1] + s[1] + s[2] + s[2];
  const n = parseInt(s, 16);
  return { r: ((n >> 16) & 255) / 255, g: ((n >> 8) & 255) / 255, b: (n & 255) / 255 };
}

function rgbToHsv(r: number, g: number, b: number): Hsv {
  const mx = Math.max(r, g, b);
  const mn = Math.min(r, g, b);
  const d = mx - mn;
  let h = 0;
  if (d > 0) {
    if (mx === r) h = ((g - b) / d) % 6;
    else if (mx === g) h = (b - r) / d + 2;
    else h = (r - g) / d + 4;
    h *= 60;
    if (h < 0) h += 360;
  }
  return { h, s: mx === 0 ? 0 : d / mx, v: mx };
}

function rgbToHsl(r: number, g: number, b: number): Hsl {
  const mx = Math.max(r, g, b);
  const mn = Math.min(r, g, b);
  const l = (mx + mn) / 2;
  const d = mx - mn;
  if (d === 0) return { h: 0, s: 0, l: l * 100 };
  const s = l > 0.5 ? d / (2 - mx - mn) : d / (mx + mn);
  let h: number;
  if (mx === r) h = ((g - b) / d + (g < b ? 6 : 0)) * 60;
  else if (mx === g) h = ((b - r) / d + 2) * 60;
  else h = ((r - g) / d + 4) * 60;
  return { h, s: s * 100, l: l * 100 };
}

function toHex2(n: number): string {
  return Math.round(Math.min(1, Math.max(0, n)) * 255)
    .toString(16)
    .padStart(2, "0");
}

export function hexToHsv(hex: string): Hsv {
  const c = parseHex(hex) ?? { r: 0, g: 0, b: 0 };
  return rgbToHsv(c.r, c.g, c.b);
}

export function hexToHsl(hex: string): Hsl | null {
  const c = parseHex(hex);
  return c ? rgbToHsl(c.r, c.g, c.b) : null;
}

/** HSV → #rrggbb */
export function hsvToHex(h: number, s: number, v: number): string {
  const hh = ((((h % 360) + 360) % 360) / 60) as number;
  const c = v * s;
  const x = c * (1 - Math.abs((hh % 2) - 1));
  const m = v - c;
  const [r, g, b] =
    hh < 1 ? [c, x, 0] : hh < 2 ? [x, c, 0] : hh < 3 ? [0, c, x] : hh < 4 ? [0, x, c] : hh < 5 ? [x, 0, c] : [c, 0, x];
  return `#${toHex2(r + m)}${toHex2(g + m)}${toHex2(b + m)}`;
}
