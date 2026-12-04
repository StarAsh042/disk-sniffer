/**
 * 浏览器 Mock 实现：无 Tauri 后端时也能完整体验 UI。
 * 支持多会话并行（每个 sessionId 独立进度/暂停/显示开关）。
 */
import type { RectNode, ScanEvent } from "./types";

type MockKind = "dir" | "file" | "free" | "unaccessible";

interface MockNode {
  name: string;
  parent: number;
  kind: MockKind;
  size: number;
  children: number[];
}

const SUB_NAMES = [
  "data", "cache", "logs", "docs", "video", "audio", "backup", "node_modules",
  "target", "build", "assets", "models", "proj-alpha", "proj-beta", "archive", "screenshots",
];
const FILE_NAMES = [
  "report-2026.xlsx", "backup.zip", "model.safetensors", "movie.mp4", "setup.exe",
  "logs.txt", "photo.jpg", "crash.dmp", "data.parquet", "app.apk", "video-cut.mp4", "disk.img",
  "wallpaper.webp", "icon.gif", "song.mp3", "manual.pdf", "docs.docx", "source.rar",
];

const nodes: MockNode[] = [];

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

function squarify(
  items: [number, number][],
  x: number,
  y: number,
  w: number,
  h: number,
): [number, R][] {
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

function mockLayout(
  rootId: number, width: number, height: number, maxDepth: number,
  showFree: boolean, showUnacc: boolean,
): RectNode[] {
  const out: RectNode[] = [];
  // 目录标题条高度，与后端 layout.rs 的 PAD_TOP 保持一致（须容纳 14px 标签的名称行）
  const PAD_TOP = 22;
  const PAD_SIDE = 2;
  const recurse = (
    id: number, x: number, y: number, w: number, h: number,
    depth: number, parentSize: number,
  ) => {
    const n = nodes[id];
    out.push({
      id, name: n.name, size: n.size, parentSize,
      isDir: n.kind === "dir", kind: n.kind, depth, x, y, w, h, provisional: false,
    });
    if (out.length >= 10000 || depth >= maxDepth || !n.children.length) return;
    const ix = x + PAD_SIDE, iy = y + PAD_TOP;
    const iw = w - PAD_SIDE * 2, ih = h - PAD_TOP - PAD_SIDE;
    if (iw < 16 || ih < 18 || iw * ih < 600) return;
    // 显示开关在布局前过滤（与后端一致）：被隐藏的伪节点不占布局空间
    const kids: [number, number][] = n.children
      .filter((c) =>
        nodes[c].kind === "free" ? showFree : nodes[c].kind === "unaccessible" ? showUnacc : true,
      )
      .map((c) => [c, nodes[c].size] as [number, number]);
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

// ---------- 多会话模拟 ----------

const listeners = new Set<(e: ScanEvent) => void>();
let timer: ReturnType<typeof setInterval> | null = null;
let viewport = { width: 1280, height: 720 };
let frameIntervalMs = 200;
interface Sim {
  tick: number;
  path: string;
  paused: boolean;
  previewRoot: number;
}
const sims = new Map<string, Sim>();
const flags = new Map<string, { free: boolean; unacc: boolean }>();

function ensureTimer(): void {
  if (!timer) timer = setInterval(mockTick, 110);
}

function stopTimerIfIdle(): void {
  if (sims.size === 0 && timer) {
    clearInterval(timer);
    timer = null;
  }
}

function mockTick(): void {
  for (const [id, sim] of [...sims]) {
    if (sim.paused) continue;
    sim.tick++;
    const fl = flags.get(id) ?? { free: false, unacc: false };
    listeners.forEach((l) =>
      l({
        type: "progress",
        data: {
          sessionId: id,
          files: sim.tick * 1730,
          dirs: sim.tick * 96,
          bytes: sim.tick * 51_000_000,
          usedBytes: 5.9e11,
          current: `${sim.path}模拟\\目录${sim.tick}`,
        },
      }),
    );
    // 按设置的帧间隔推送实时预览帧（过滤开关同步生效）
    const framesEvery = Math.max(1, Math.round(frameIntervalMs / 110));
    if (sim.tick % framesEvery === 0) {
      const all = mockLayout(
        sim.previewRoot, viewport.width, viewport.height, 3, fl.free, fl.unacc,
      );
      const count = Math.min(all.length, Math.max(6, Math.floor((all.length * sim.tick) / 14)));
      const rects = all
        .slice(0, count)
        .map((r) => ({ ...r, provisional: true }));
      listeners.forEach((l) =>
        l({
          type: "frame",
          data: { sessionId: id, rootId: sim.previewRoot, frameIndex: Math.floor(sim.tick / 2), rects, width: viewport.width, height: viewport.height, usedBytes: 5.9e11 },
        }),
      );
    }
    if (sim.tick >= 14) {
      let dirs = 0;
      let files = 0;
      for (const n of nodes) n.kind === "dir" ? dirs++ : files++;
      listeners.forEach((l) =>
        l({
          type: "complete",
          data: {
            sessionId: id, rootId: 0, rootPath: sim.path, totalSize: nodes[0].size,
            files, dirs, errors: 0, skipped: 0, durationMs: 1600, cancelled: false,
          },
        }),
      );
      sims.delete(id);
    }
  }
  stopTimerIfIdle();
}

function emitCancelled(id: string): void {
  listeners.forEach((l) =>
    l({
      type: "complete",
      data: {
        sessionId: id, rootId: 0, rootPath: "C:\\", totalSize: 0, files: 0, dirs: 0,
        errors: 0, skipped: 0, durationMs: 0, cancelled: true,
      },
    }),
  );
}

export async function mockOnScanEvent(handler: (e: ScanEvent) => void): Promise<() => void> {
  listeners.add(handler);
  return () => listeners.delete(handler);
}

export function mockPickDirectory(): string {
  return "C:\\Users\\Example\\Documents";
}

export async function mockInvoke(cmd: string, args: Record<string, unknown>): Promise<unknown> {
  const session = (args.session as string) ?? "mock";
  switch (cmd) {
    case "list_drives":
      return [
        { mount: "C:\\", total: 1.02e12, free: 4.3e11 },
        { mount: "D:\\", total: 4e12, free: 2.1e12 },
      ];
    case "start_scan":
      sims.set(session, { tick: 0, path: (args.path as string) || "C:\\", paused: false, previewRoot: 0 });
      flags.set(session, { free: false, unacc: false });
      ensureTimer();
      return null;
    case "cancel_scan": {
      if (sims.has(session)) {
        sims.delete(session);
        emitCancelled(session);
      }
      stopTimerIfIdle();
      return null;
    }
    case "toggle_pause": {
      const sim = sims.get(session);
      if (!sim) throw new Error("没有进行中的扫描");
      sim.paused = !sim.paused;
      return sim.paused;
    }
    case "set_preview_root": {
      const sim = sims.get(session);
      if (sim) sim.previewRoot = (args.rootId as number) || 0;
      return null;
    }
    case "set_viewport":
      viewport = {
        width: (args.width as number) || 1280,
        height: (args.height as number) || 720,
      };
      return null;
    case "set_show_flags":
      flags.set(session, { free: !!args.free, unacc: !!args.unaccessible });
      return null;
    case "set_frame_interval":
      frameIntervalMs = (args.intervalMs as number) || 200;
      return null;
    case "layout_tree": {
      const fl = flags.get(session) ?? { free: false, unacc: false };
      // 按当前视图根布局（进入下一级后只显示该子树）
      return mockLayout(
        (args.rootId as number) || 0,
        (args.width as number) || 1280,
        (args.height as number) || 720,
        args.depth as number,
        fl.free,
        fl.unacc,
      );
    }
    case "node_path":
      return mockPath(args.id as number);
    case "reveal_node":
      console.warn("[mock] reveal_node", args.id);
      return null;
    default:
      throw new Error(`未知命令：${cmd}`);
  }
}
