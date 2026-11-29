/** 外观设置：颜色预设 / 基色 / 填充风格 / 圆角描边字号间隙（全局，localStorage 持久化） */

export type Palette = "deepblue" | "contrast" | "warm" | "coolgray" | "custom";
export type FillStyle = "gradient" | "flat" | "dots" | "stripe";

export interface Appearance {
  palette: Palette;
  /** 自定义基色（palette === "custom" 时生效），HSL hue 0–360 */
  hue: number;
  fill: FillStyle;
  /** 方块圆角 0–8px */
  radius: number;
  /** 描边宽度 0–2px */
  stroke: number;
  /** 块内标签字号 9–14px */
  fontSize: number;
  /** 方块间与标题条的间隙 0–6px */
  pad: number;
}

export const DEFAULT_APPEARANCE: Appearance = {
  palette: "deepblue",
  hue: 210,
  fill: "gradient",
  radius: 0,
  stroke: 1,
  fontSize: 11,
  pad: 2,
};

const KEY = "dsniffer.appearance";

export function loadAppearance(): Appearance {
  try {
    const raw = localStorage.getItem(KEY);
    if (!raw) return { ...DEFAULT_APPEARANCE };
    const parsed = JSON.parse(raw) as Partial<Appearance>;
    return { ...DEFAULT_APPEARANCE, ...parsed };
  } catch {
    return { ...DEFAULT_APPEARANCE };
  }
}

export function saveAppearance(a: Appearance): void {
  try {
    localStorage.setItem(KEY, JSON.stringify(a));
  } catch {
    /* 忽略 */
  }
}

/** 每个预设的色相序列（按深度循环）与饱和度 */
const PRESET_HUES: Record<Exclude<Palette, "custom">, number[]> = {
  deepblue: [210, 186, 262, 152, 28, 328],
  contrast: [210, 30, 120, 270, 330, 180],
  warm: [20, 35, 10, 340, 50, 15],
  coolgray: [220, 220, 220, 220, 220, 220],
};

const PRESET_SAT: Record<Exclude<Palette, "custom">, number> = {
  deepblue: 46,
  contrast: 62,
  warm: 48,
  coolgray: 8,
};

export function blockColor(
  a: Appearance,
  depth: number,
  share: number,
  kind: "dir" | "file",
): { h: number; s: number; l: number } {
  const t = Math.min(1, Math.sqrt(Math.max(0, share)));
  const sat = (a.palette === "coolgray" ? PRESET_SAT.coolgray : kind === "dir" ? 46 : 38) * (a.palette === "contrast" ? PRESET_SAT.contrast / 46 : 1);
  let h: number;
  if (a.palette === "custom") {
    h = a.hue;
  } else {
    const hues = PRESET_HUES[a.palette];
    h = hues[depth % hues.length];
  }
  const base = a.fill === "flat" ? 18 + Math.min(1, depth) * 8 : 16 + 24 * t;
  const l = Math.round(base + (a.palette === "contrast" ? 6 : 0));
  return { h, s: sat, l };
}
