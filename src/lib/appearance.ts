/** 外观设置：着色方法预设 + 自定义基色（全局，localStorage 持久化） */

export type ColorMethod = "sniffer" | "multicolor" | "custom";

export interface Appearance {
  method: ColorMethod;
  /** 自定义基色（method === "custom" 时生效），HSL hue 0–360 */
  customHue: number;
}

const KEY = "dsniffer.appearance";

export const DEFAULT_APPEARANCE: Appearance = {
  method: "sniffer",
  customHue: 205,
};

export function loadAppearance(): Appearance {
  try {
    const raw = localStorage.getItem(KEY);
    if (!raw) return { ...DEFAULT_APPEARANCE };
    const parsed = JSON.parse(raw) as Partial<Appearance>;
    const method = (["sniffer", "multicolor", "custom"] as const).includes(
      parsed.method as ColorMethod,
    )
      ? (parsed.method as ColorMethod)
      : DEFAULT_APPEARANCE.method;
    return { method, customHue: Number(parsed.customHue ?? DEFAULT_APPEARANCE.customHue) };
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
