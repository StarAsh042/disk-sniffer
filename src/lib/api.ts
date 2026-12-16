/**
 * 后端调用封装：所有扫描相关命令按 sessionId 路由。
 * 浏览器（非 Tauri）环境自动切换到 Mock 实现。
 */
import type { DriveInfo, FileEntry, McpSetup, McpStatusView, NavEntry, RectNode, ScanEvent, ScanFrame, ScanProgress, ScanSummary, UpdateInfo } from "./types";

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
    listen<{ sessionId: string; message: string }>("scan-error", (e) =>
      handler({ type: "error", data: e.payload }),
    ),
  ]);
  return () => unlisteners.forEach((u) => u());
}

export function listDrives(): Promise<DriveInfo[]> {
  return invoke<DriveInfo[]>("list_drives");
}

/** 选择要扫描的文件夹（系统对话框）；取消返回 null */
export async function pickDirectory(): Promise<string | null> {
  if (!isTauri) {
    const { mockPickDirectory } = await import("./mock");
    return mockPickDirectory();
  }
  return invoke<string | null>("pick_folder");
}

export function startScan(
  session: string,
  path: string,
  excludes: string[] = [],
  engine: string = "auto",
): Promise<void> {
  return invoke<void>("start_scan", { session, path, excludes, engine });
}

export function cancelScan(session: string): Promise<void> {
  return invoke<void>("cancel_scan", { session });
}

export function togglePause(session: string): Promise<boolean> {
  return invoke<boolean>("toggle_pause", { session });
}

/** 扫描中切换实时预览根（前端导航时调用，帧按该子树布局） */
export function setPreviewRoot(session: string, rootId: number): Promise<void> {
  return invoke<void>("set_preview_root", { session, rootId });
}

/** 同步前端内容区尺寸，实时预览帧按此尺寸布局 */
export function setViewport(session: string, width: number, height: number): Promise<void> {
  return invoke<void>("set_viewport", { session, width, height });
}

export function setShowFlags(
  session: string,
  free: boolean,
  unaccessible: boolean,
): Promise<void> {
  return invoke<void>("set_show_flags", { session, free, unaccessible });
}

export function setFrameInterval(session: string, intervalMs: number): Promise<void> {
  return invoke<void>("set_frame_interval", { session, intervalMs });
}

export function layoutTree(
  session: string,
  rootId: number,
  width: number,
  height: number,
  depth: number,
): Promise<RectNode[]> {
  return invoke<RectNode[]>("layout_tree", { session, rootId, width, height, depth });
}

export function nodePath(session: string, id: number): Promise<string> {
  return invoke<string>("node_path", { session, id });
}

/** 全树最大的文件（默认 100，上限 1000） */
export function largestFiles(session: string, limit?: number): Promise<FileEntry[]> {
  return invoke<FileEntry[]>("largest_files", { session, limit });
}

/** 从根到指定节点的祖先链（含自身） */
export function nodeAncestors(session: string, id: number): Promise<NavEntry[]> {
  return invoke<NavEntry[]>("node_ancestors", { session, id });
}

export function revealNode(session: string, id: number): Promise<void> {
  return invoke<void>("reveal_node", { session, id });
}

// ---------- MCP 接入 ----------

/** MCP 程序路径、DSH 接入指令与 dsh-panel 可用性 */
export function mcpSetup(): Promise<McpSetup> {
  return invoke<McpSetup>("mcp_setup");
}

/** 读取 MCP 服务器心跳；从未启动过返回 null */
export function mcpStatus(): Promise<McpStatusView | null> {
  return invoke<McpStatusView | null>("mcp_status");
}

/** 把 disk-sniffer MCP 写进 DSH 配置（调用 dsh-panel），返回命令输出 */
export function installMcpDsh(profile?: string): Promise<string> {
  return invoke<string>("install_mcp_dsh", { profile });
}

// ---------- 软件更新 ----------

/** 检查更新（null = 已是最新）；useProxy=false 时强制直连 */
export function checkUpdate(useProxy: boolean): Promise<UpdateInfo | null> {
  return invoke<UpdateInfo | null>("check_update", { useProxy });
}

/** 下载并校验安装包，返回本地路径 */
export function downloadUpdate(
  url: string,
  sha256: string,
  name: string,
  useProxy: boolean,
): Promise<string> {
  return invoke<string>("download_update", { url, sha256, name, useProxy });
}

/** 静默安装并重启（应用会退出） */
export function installUpdate(path: string): Promise<void> {
  return invoke<void>("install_update", { path });
}

/** 配套 Skill 的 Markdown 原文（复制用） */
export function mcpSkillContent(): Promise<string> {
  return invoke<string>("mcp_skill_content");
}
