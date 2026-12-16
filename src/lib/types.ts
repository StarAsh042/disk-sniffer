/** 与后端 serde DTO 一一对应；事件 payload 均携带 sessionId 供会话路由 */

export interface DriveInfo {
  mount: string;
  total: number;
  free: number;
}

export type NodeKind = "dir" | "file" | "free" | "unaccessible";

/** 后端布局命令返回的矩形（绘制顺序 = 数组顺序，先父后子） */
export interface RectNode {
  id: number;
  name: string;
  size: number;
  parentSize: number;
  isDir: boolean;
  kind: NodeKind;
  depth: number;
  x: number;
  y: number;
  w: number;
  h: number;
  /** 扫描中的临时数据：大小为已扫描部分的下界 */
  provisional: boolean;
  /** 待扫描目录：已发现但尚未开始扫描，大小为占位值 */
  pending: boolean;
}

export interface ScanProgress {
  sessionId: string;
  files: number;
  dirs: number;
  bytes: number;
  /** 所在卷已用空间快照（估算 ETA 用） */
  usedBytes: number;
  current: string;
}

/** 扫描进行中推送的实时预览帧（浅层布局，rootId = 帧对应的预览根） */
export interface ScanFrame {
  sessionId: string;
  rootId: number;
  frameIndex: number;
  rects: RectNode[];
  width: number;
  height: number;
  usedBytes: number;
}

export interface ScanSummary {
  sessionId: string;
  rootId: number;
  rootPath: string;
  totalSize: number;
  files: number;
  dirs: number;
  errors: number;
  skipped: number;
  durationMs: number;
  cancelled: boolean;
}

export interface ScanError {
  sessionId: string;
  message: string;
}

export type ScanEvent =
  | { type: "progress"; data: ScanProgress }
  | { type: "frame"; data: ScanFrame }
  | { type: "complete"; data: ScanSummary }
  | { type: "error"; data: ScanError };

/** 一个标签会话的完整前端状态 */
export type SessionState = {  id: string;
  label: string;
  path: string;
  /** 扫描根节点 id（首帧播种；取消/完成后复位） */
  scanRootId: number | null;
  navStack: { id: number; name: string }[];
  fwdStack: { id: number; name: string }[];
  scanning: boolean;
  paused: boolean;
  progress: ScanProgress | null;
  preview: ScanFrame | null;
  summary: ScanSummary | null;
  errorMsg: string;
  filterText: string;
  depth: number;
  showFree: boolean;
  showUnacc: boolean;
  scanGen: number;
  /** 扫描开始时刻（ETA 估算用） */
  scanStartedAt: number;
  /** 平滑后的剩余秒数（null = 尚未估算） */
  etaSeconds: number | null;
  etaText: string;
  /** 扫描根是否为卷根（决定可用空间开关是否可用） */
  rootIsVolume: boolean;
  /** 最大文件面板是否展开 */
  topOpen: boolean;
  /** 面板里的最大文件列表 */
  topFiles: FileEntry[];
};

/** 最大文件面板的一行 */
export interface FileEntry {
  id: number;
  name: string;
  path: string;
  size: number;
  parentId: number;
}

/** 导航链的一节 */
export interface NavEntry {
  id: number;
  name: string;
}

/** MCP 接入所需的路径与指令（设置页展示用） */
export interface McpSetup {
  /** disk-sniffer-mcp.exe 的路径；找不到时为 null */
  serverPath: string | null;
  /** 可直接粘贴的 DSH 接入指令 */
  dshCommand: string;
  /** 本机是否找到 dsh-panel */
  dshAvailable: boolean;
  /** 是否检测到 DSH（dsh-panel 或 ~/.dsh） */
  dshDetected: boolean;
  /** 一键安装写入的 DSH profile */
  dshProfile: string;
}

/** MCP 服务器心跳状态（连接指示灯） */
export interface McpStatusView {
  alive: boolean;
  pid: number;
  serverVersion: string;
  clientName: string | null;
  clientVersion: string | null;
  /** 距离最后一次心跳的毫秒数 */
  lastSeenMsAgo: number;
}

/** 检查更新的结果（null 表示已是最新） */
export interface UpdateInfo {
  current: string;
  version: string;
  notes: string;
  url: string;
  sha256: string;
  assetName: string;
  /** 版本清单实际来自哪里（排查用） */
  source: string;
}
