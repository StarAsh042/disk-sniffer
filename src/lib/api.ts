/**
 * 后端调用封装。在浏览器（非 Tauri）环境自动切换到 Mock 实现，
 * 方便 `npm run dev` 直接调试 UI。
 */
import type { DriveInfo, RectNode, ScanEvent, ScanFrame, ScanProgress, ScanSummary } from "./types";

export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauri) {
    const { mockInvoke } = await import("./mock");
    return mockInvoke(cmd, args ?? {}) as T;
  }
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(cmd, args);
}

export async function onScanEvent(handler: (e: ScanEvent) => void): Promise<() => void> {
  if (!isTauri) {
    const { mockOnScanEvent } = await import("./mock");
    return mockOnScanEvent(handler);
  }
  const { listen } = await import("@tauri-apps/api/event");
  const unlisteners = await Promise.all([
    listen<ScanProgress>("scan-progress", (e) => handler({ type: "progress", data: e.payload })),
    listen<ScanFrame>("scan-frame", (e) => handler({ type: "frame", data: e.payload })),
    listen<ScanSummary>("scan-complete", (e) => handler({ type: "complete", data: e.payload })),
    listen<string>("scan-error", (e) => handler({ type: "error", data: e.payload })),
  ]);
  return () => unlisteners.forEach((u) => u());
}

export function listDrives(): Promise<DriveInfo[]> {
  return invoke<DriveInfo[]>("list_drives");
}

export function startScan(path: string): Promise<void> {
  return invoke<void>("start_scan", { path });
}

export function cancelScan(): Promise<void> {
  return invoke<void>("cancel_scan");
}

/** 暂停/继续当前扫描，返回切换后的暂停状态 */
export function togglePause(): Promise<boolean> {
  return invoke<boolean>("toggle_pause");
}

/** 设置可用空间 / 不可访问空间的显示开关 */
export function setShowFlags(free: boolean, unaccessible: boolean): Promise<void> {
  return invoke<void>("set_show_flags", { free, unaccessible });
}

/** 设置实时预览帧间隔（毫秒） */
export function setFrameInterval(intervalMs: number): Promise<void> {
  return invoke<void>("set_frame_interval", { intervalMs });
}

/** 新建一个窗口（独立扫描状态） */
export function createWindow(): Promise<string> {
  return invoke<string>("create_window");
}

/** 同步前端内容区尺寸，实时预览帧按此尺寸布局 */
export function setViewport(width: number, height: number): Promise<void> {
  return invoke<void>("set_viewport", { width, height });
}

export function layoutTree(
  rootId: number,
  width: number,
  height: number,
  depth: number,
): Promise<RectNode[]> {
  return invoke<RectNode[]>("layout_tree", { rootId, width, height, depth });
}

export function nodePath(id: number): Promise<string> {
  return invoke<string>("node_path", { id });
}

export function revealNode(id: number): Promise<void> {
  return invoke<void>("reveal_node", { id });
}
