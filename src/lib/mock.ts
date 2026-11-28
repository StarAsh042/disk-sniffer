/**
 * 浏览器 Mock 实现：无 Tauri 后端时也能完整体验 UI。
 * 结构与 Rust 侧一致（arena + parent 链），布局是 squarify 的 TS 移植。
 */
import type { DriveInfo, RectNode, ScanEvent } from "./types";

type MockKind = "dir" | "file" | "free" | "unaccessible";

interface MockNode {
  name: string;
  parent: number;
  kind: MockKind;
  size: number;
  children: number[];
}

const nodes: MockNode[] = [];

const SUB_NAMES = [
  "data", "cache", "logs", "docs", "video", "audio", "backup", "node_modules",
  "target", "build", "assets", "models", "proj-alpha", "proj-beta", "archive", "screenshots",
];
const FILE_NAMES = [
  "report-2026.xlsx", "backup.zip", "model.safetensors", "movie.mp4", "setup.exe",
  "logs.txt", "photo.jpg", "crash.dmp", "data.parquet", "app.apk", "video-cut.mp4", "disk.img",
];

function genChildren(parent: number, depth: number, budget: number): number {
  let sum = 0;
  const dirs = depth <= 4 ? 2 + Math.floor(Math.random() * 4) : 0;
  const files = 2 + Math.floor(Math.random() * 6);
  for (let k = 0; k < dirs; k++) {
    const id = nodes.length;
    nodes.push({
      name: SUB_NAMES[(id * 7 + depth * 3) % SUB_NAMES.length],
      parent, kind: "dir", size: 0, children: [],
    });
    nodes[parent].children.push(id);
    sum += genChildren(id, depth + 1, budget * (0.25 + Math.random() * 0.5));
  }
  for (let k = 0; k < files; k++) {
    const size = Math.floor(Math.pow(Math.random(), 3.2) * budget * 0.6) + 2048;
    const id = nodes.length;
    nodes.push({
      name: FILE_NAMES[(id * 5 + depth) % FILE_NAMES.length],
      parent, kind: "file", size, children: [],
    });
    nodes[parent].children.push(id);
    sum += size;
  }
  nodes[parent].size += sum;
  return sum;
}

// 根节点 id = 0
nodes.push({ name: "C:", parent: -1, kind: "dir", size: 0, children: [] });
genChildren(0, 1, 4.2e11);
// 可用空间伪节点（快照值，不计入目录聚合）+ 一个不可访问示例
const freeId = nodes.length;
nodes.push({ name: "可用空间", parent: 0, kind: "free", size: 4.3e11, children: [] });
nodes[0].children.push(freeId);
const unaccId = nodes.length;
nodes.push({ name: "不可访问区域", parent: 0, kind: "unaccessible", size: 3e9, children: [] });
nodes[0].children.push(unaccId);

function totalOf(): number {
  return nodes[0].size;
}

// ---------- squarify 的 TS 移植（与 layout.rs 保持一致） ----------

interface R {
  x: number;
  y: number;
  w: number;
  h: number;
}

function worstRatio(row: [number, number][], newA: number, total: number, span: number): number {
  if (total <= 0 || span <= 0) return Infinity;
  const s2 = total * total;
  let worst = 0;
  const check = (a: number) => {
    const x = (a * span * span) / s2;
    const r = x > 1 ? x : 1 / x;
    if (r > worst) worst = r;
  };
  for (const [, a] of row) check(a);
  check(newA);
  return worst;
}

function squarify(items: [number, number][], x: number, y: number, w: number, h: number): [number, R][] {
  if (!items.length || w <= 0 || h <= 0) return [];
  const total = items.reduce((s, it) => s + it[1], 0);
  const area = w * h;
  let areas: [number, number][] = items.map(([id, s]) => {
    if (total <= 0) return [id, area / items.length];
    return [id, s === 0 ? total * 1e-9 : s] as [number, number];
  });
  const sum = areas.reduce((s, a) => s + a[1], 0);
  areas = areas.map(([id, a]) => [id, (a * area) / sum] as [number, number]);
  areas.sort((a, b) => b[1] - a[1]);

  const out: [number, R][] = [];
  let rx = x, ry = y, rw = w, rh = h, i = 0;
  while (i < areas.length) {
    if (rw <= 0.5 || rh <= 0.5) break;
    const horiz = rw >= rh;
    const span = horiz ? rw : rh;
    const row: [number, number][] = [];
    let rowArea = 0;
    let best = Infinity;
    while (i < areas.length) {
      const a = areas[i][1];
      const s2 = rowArea + a;
      const wr = worstRatio(row, a, s2, span);
      if (row.length && wr > best) break;
      best = wr;
      row.push(areas[i]);
      rowArea = s2;
      i++;
    }
    const t = rowArea / span;
    if (horiz) {
      let cx = rx;
      for (const [id, a] of row) {
        const cw = a / t;
        out.push([id, { x: cx, y: ry, w: cw, h: t }]);
        cx += cw;
      }
      ry += t;
      rh -= t;
    } else {
      let cy = ry;
      for (const [id, a] of row) {
        const ch = a / t;
        out.push([id, { x: rx, y: cy, w: t, h: ch }]);
        cy += ch;
      }
      rx += t;
      rw -= t;
    }
  }
  return out;
}

function mockLayout(rootId: number, width: number, height: number, maxDepth: number): RectNode[] {
  const out: RectNode[] = [];
  const PAD_TOP = 14;
  const PAD_SIDE = 2;
  const recurse = (id: number, x: number, y: number, w: number, h: number, depth: number, parentSize: number) => {
    const n = nodes[id];
    out.push({ id, name: n.name, size: n.size, parentSize, isDir: n.kind === "dir", kind: n.kind, depth, x, y, w, h, provisional: false });
    if (out.length >= 10000 || depth >= maxDepth || !n.children.length) return;
    const ix = x + PAD_SIDE, iy = y + PAD_TOP;
    const iw = w - PAD_SIDE * 2, ih = h - PAD_TOP - PAD_SIDE;
    if (iw < 16 || ih < 18 || iw * ih < 600) return;
    const kids: [number, number][] = n.children.map((c) => [c, nodes[c].size]);
    kids.sort((a, b) => b[1] - a[1]);
    for (const [cid, r] of squarify(kids, ix, iy, iw, ih)) {
      recurse(cid, r.x, r.y, r.w, r.h, depth + 1, n.size);
    }
  };
  recurse(rootId, 0, 0, width, height, 0, nodes[rootId].size);
  return out;
}

function mockPath(id: number): string {
  const parts: string[] = [];
  let cur = id;
  while (cur > 0) {
    parts.push(nodes[cur].name);
    cur = nodes[cur].parent;
  }
  parts.reverse();
  return ["C:", ...parts].join("\\");
}

// ---------- 事件与命令分发 ----------

const listeners = new Set<(e: ScanEvent) => void>();
let timer: ReturnType<typeof setInterval> | null = null;
let viewport = { width: 1280, height: 720 };
let paused = false;
let frameIntervalMs = 200;

function stopSim(): void {
  if (timer) {
    clearInterval(timer);
    timer = null;
  }
}

function simulateScan(path: string): void {
  stopSim();
  paused = false;
  let tick = 0;
  timer = setInterval(() => {
    if (paused) return;
    tick++;
    for (const l of listeners) {
      l({
        type: "progress",
        data: {
          files: tick * 1730,
          dirs: tick * 96,
          bytes: tick * 51_000_000,
          current: `${path}模拟\\目录${tick}`,
        },
      });
    }
    // 按设置的帧间隔推送实时预览帧：矩形按绘制顺序逐批出现，模拟块增长
    const framesEvery = Math.max(1, Math.round(frameIntervalMs / 110));
    if (tick % framesEvery === 0) {
      const all = mockLayout(0, viewport.width, viewport.height, 3);
      const count = Math.min(all.length, Math.max(6, Math.floor((all.length * tick) / 14)));
      const rects = all.slice(0, count).map((r) => ({ ...r, provisional: true }));
      for (const l of listeners) {
        l({
          type: "frame",
          data: { frameIndex: tick / 2, rects, width: viewport.width, height: viewport.height },
        });
      }
    }
    if (tick >= 14) {
      stopSim();
      let files = 0;
      let dirs = 0;
      for (const n of nodes) n.kind === "dir" ? dirs++ : files++;
      for (const l of listeners) {
        l({
          type: "complete",
          data: {
            rootId: 0,
            rootPath: path,
            totalSize: totalOf(),
            files,
            dirs,
            errors: 0,
            skipped: 0,
            durationMs: 1600,
            cancelled: false,
          },
        });
      }
    }
  }, 110);
}

export async function mockOnScanEvent(handler: (e: ScanEvent) => void): Promise<() => void> {
  listeners.add(handler);
  return () => listeners.delete(handler);
}

export async function mockInvoke(cmd: string, args: Record<string, unknown>): Promise<unknown> {
  switch (cmd) {
    case "list_drives":
      return [
        { mount: "C:\\", total: 1.02e12, free: 4.3e11 },
        { mount: "D:\\", total: 4e12, free: 2.1e12 },
      ] as DriveInfo[];
    case "start_scan":
      simulateScan((args.path as string) || "C:\\");
      return null;
    case "set_viewport":
      viewport = {
        width: (args.width as number) || 1280,
        height: (args.height as number) || 720,
      };
      return null;
    case "toggle_pause":
      paused = !paused;
      return paused;
    case "set_frame_interval":
      frameIntervalMs = (args.intervalMs as number) || 200;
      return null;
    case "create_window":
      console.warn("[mock] create_window（浏览器模式不支持多窗口）");
      return "mock-window";
    case "cancel_scan":
      stopSim();
      for (const l of listeners) {
        l({
          type: "complete",
          data: {
            rootId: 0, rootPath: "C:\\", totalSize: 0, files: 0, dirs: 0,
            errors: 0, skipped: 0, durationMs: 0, cancelled: true,
          },
        });
      }
      return null;
    case "layout_tree":
      return mockLayout(
        args.rootId as number,
        args.width as number,
        args.height as number,
        args.depth as number,
      );
    case "node_path":
      return mockPath(args.id as number);
    case "reveal_node":
      console.warn("[mock] reveal_node", args.id);
      return null;
    default:
      throw new Error(`未知命令：${cmd}`);
  }
}
