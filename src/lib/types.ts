/** 与 Rust 侧 serde camelCase DTO 一一对应 */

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
}

/** 扫描进行中推送的实时预览帧（浅层布局） */
export interface ScanFrame {
  frameIndex: number;
  rects: RectNode[];
  width: number;
  height: number;
}

export interface ScanProgress {
  files: number;
  dirs: number;
  bytes: number;
  current: string;
}

export interface ScanSummary {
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

export type ScanEvent =
  | { type: "progress"; data: ScanProgress }
  | { type: "frame"; data: ScanFrame }
  | { type: "complete"; data: ScanSummary }
  | { type: "error"; data: string };
