/**
 * 浏览器 Mock 实现：无 Tauri 后端时也能完整体验 UI。
 * 支持多会话并行（每个 sessionId 独立进度/暂停/显示开关/预览根）。
 * 扫描过程与后端行为一致：开始时先给出全部一级条目（目录标记「待扫描」），
 * 其后逐步揭示更深层；导航/显示开关变化时立即补一帧，暂停时同样生效。
 */
import type { RectNode, ScanEvent } from "./types";

type MockKind = "dir" | "file" | "free" | "unaccessible";

interface MockNode {
  name: string;
  parent: number;
  kind: MockKind;
  size: number;
  children: number[];
  /** 已发现但尚未开始扫描（只出现在扫描帧的裁剪树里，大小为占位值） */
  pending: boolean;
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
      parent, kind: "dir", size: 0, children: [], pending: false,
    });
    nodes[parent].children.push(id);
    sum += genChildren(id, depth + 1, budget * (0.25 + Math.random() * 0.5));
  }
  for (let k = 0; k < files; k++) {
    const size = Math.floor(Math.pow(Math.random(), 3.2) * budget * 0.6) + 2048;
    const id = nodes.length;
    nodes.push({
      name: FILE_NAMES[(id * 5 + depth) % FILE_NAMES.length],
      parent, kind: "file", size, children: [], pending: false,
    });
    nodes[parent].children.push(id);
    sum += size;
  }
  nodes[parent].size += sum;
  return sum;
}

// 根节点 id = 0
nodes.push({ name: "C:", parent: -1, kind: "dir", size: 0, children: [], pending: false });
genChildren(0, 1, 4.2e11);
// 可用空间伪节点（快照值，不计入目录聚合）+ 一个不可访问示例
const freeId = nodes.length;
nodes.push({ name: "可用空间", parent: 0, kind: "free", size: 4.3e11, children: [], pending: false });
nodes[0].children.push(freeId);
const unaccId = nodes.length;
nodes.push({ name: "不可访问区域", parent: 0, kind: "unaccessible", size: 3e9, children: [], pending: false });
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

/** 布局一棵 Mock 树；扫描帧传入按进度裁剪的树，其余情况用完整的 nodes */
function mockLayout(
  rootId: number, width: number, height: number, maxDepth: number,
  showFree: boolean, showUnacc: boolean, tree: MockNode[] = nodes,
): RectNode[] {
  const out: RectNode[] = [];
  // 目录标题条高度，与后端 layout.rs 的 PAD_TOP 保持一致（须容纳 14px 标签的名称行）
  const PAD_TOP = 22;
  const PAD_SIDE = 2;
  const recurse = (
    id: number, x: number, y: number, w: number, h: number,
    depth: number, parentSize: number,
  ) => {
    const n = tree[id];
    out.push({
      id, name: n.name, size: n.size, parentSize,
      isDir: n.kind === "dir", kind: n.kind, depth, x, y, w, h,
      provisional: false, pending: n.pending,
    });
    if (out.length >= 10000 || depth >= maxDepth || !n.children.length) return;
    const ix = x + PAD_SIDE, iy = y + PAD_TOP;
    const iw = w - PAD_SIDE * 2, ih = h - PAD_TOP - PAD_SIDE;
    if (iw < 16 || ih < 18 || iw * ih < 600) return;
    // 显示开关在布局前过滤（与后端一致）：被隐藏的伪节点不占布局空间
    let kids: [number, number][] = n.children
      .filter((c) => {
        const k = tree[c].kind;
        return k === "free" ? showFree : k === "unaccessible" ? showUnacc : true;
      })
      .map((c) => {
        const nd = tree[c];
        // 不可访问区域大小未知：给父目录总量的 0.5% 作为最小可见面积
        const size = nd.kind === "unaccessible" && nd.size === 0 ? Math.max(1, Math.floor(n.size / 200)) : nd.size;
        return [c, size] as [number, number];
      });
    // 待扫描目录占位（同 layout.rs）：优先取「已开始扫描的兄弟目录」的平均大小；
    // 一个目录都还没开始时，把其余已知条目的总量平分给它们
    if (kids.some(([c]) => tree[c].pending)) {
      let dirSum = 0;
      let dirCnt = 0;
      let allSum = 0;
      let pendingCnt = 0;
      for (const [c, sz] of kids) {
        const nd = tree[c];
        allSum += sz;
        if (nd.pending) pendingCnt++;
        else if (nd.kind === "dir") {
          dirSum += sz;
          dirCnt++;
        }
      }
      const placeholder =
        dirCnt > 0 && dirSum > 0
          ? Math.floor(dirSum / dirCnt)
          : Math.max(1, Math.floor(allSum / Math.max(1, pendingCnt)));
      kids = kids.map(([c, sz]) => [c, tree[c].pending ? placeholder : sz] as [number, number]);
    }
    kids.sort((a, b) => b[1] - a[1]);
    for (const [cid, r] of squarify(kids, ix, iy, iw, ih)) {
      recurse(cid, r.x, r.y, r.w, r.h, depth + 1, n.size);
    }
  };
  recurse(rootId, 0, 0, width, height, 0, tree[rootId].size);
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

// ---------- 扫描过程模拟 ----------

const TOTAL_TICKS = 14;

function sortedChildren(id: number): number[] {
  return [...nodes[id].children].sort((a, b) => nodes[b].size - nodes[a].size);
}

let orderCache: number[] | null = null;
/** 发现顺序：一级条目全部排最前（对应后端开始扫描时预列一级目录），其后按深度优先逐步揭示 */
function discoveryOrder(): number[] {
  if (orderCache) return orderCache;
  const level1 = sortedChildren(0);
  const inLevel1 = new Set(level1);
  const rest: number[] = [];
  const walk = (id: number) => {
    for (const c of sortedChildren(id)) {
      if (!inLevel1.has(c)) rest.push(c);
      walk(c);
    }
  };
  for (const c of level1) walk(c);
  orderCache = [0, ...level1, ...rest];
  return orderCache;
}

/**
 * 按发现数量裁剪出一棵「扫描中」的树：目录大小 = 已发现文件之和（增量聚合的下界），
 * 有子节点但一个都还没发现的目录标记为待扫描。
 */
function frameTree(count: number): MockNode[] {
  const order = discoveryOrder();
  const discovered = new Set(order.slice(0, count));
  const tree = new Array<MockNode>(nodes.length);
  for (const id of discovered) {
    const n = nodes[id];
    const kids = n.children.filter((c) => discovered.has(c));
    const keepsOwnSize = n.kind !== "dir";
    tree[id] = {
      ...n,
      children: kids,
      size: keepsOwnSize ? n.size : 0,
      pending: !keepsOwnSize && n.children.length > 0 && kids.length === 0,
    };
  }
  for (let i = order.length - 1; i >= 0; i--) {
    const n = tree[order[i]];
    // 可用空间 / 不可访问是伪节点，不参与目录大小聚合（与后端一致）
    if (n && (n.kind === "dir" || n.kind === "file") && n.parent >= 0 && tree[n.parent]) {
      tree[n.parent].size += n.size;
    }
  }
  return tree;
}

// ---------- 多会话模拟 ----------

const listeners = new Set<(e: ScanEvent) => void>();
let timer: ReturnType<typeof setInterval> | null = null;
let viewport = { width: 1280, height: 720 };
let frameIntervalMs = 200;
interface Sim {
  tick: number;
  frames: number;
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

/** 推送一帧实时预览：一级条目在首帧即全部出现，更深层随进度揭示 */
function emitFrame(id: string, sim: Sim): void {
  const fl = flags.get(id) ?? { free: false, unacc: false };
  const order = discoveryOrder();
  const level1 = nodes[0].children.length;
  const rest = order.length - 1 - level1;
  const count = Math.min(order.length, 1 + level1 + Math.floor((rest * sim.tick) / TOTAL_TICKS));
  const rects = mockLayout(
    sim.previewRoot, viewport.width, viewport.height, 3, fl.free, fl.unacc, frameTree(count),
  ).map((r) => ({ ...r, provisional: true }));
  sim.frames += 1;
  listeners.forEach((l) =>
    l({
      type: "frame",
      data: {
        sessionId: id, rootId: sim.previewRoot, frameIndex: sim.frames, rects,
        width: viewport.width, height: viewport.height, usedBytes: 5.9e11,
      },
    }),
  );
}

function mockTick(): void {
  for (const [id, sim] of [...sims]) {
    if (sim.paused) continue;
    sim.tick++;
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
    // 按设置的帧间隔推送实时预览帧
    const framesEvery = Math.max(1, Math.round(frameIntervalMs / 110));
    if (sim.tick % framesEvery === 0) emitFrame(id, sim);
    if (sim.tick >= TOTAL_TICKS) {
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
    case "start_scan": {
      const sim: Sim = {
        tick: 0, frames: 0, path: (args.path as string) || "C:\\", paused: false, previewRoot: 0,
      };
      sims.set(session, sim);
      flags.set(session, { free: false, unacc: false });
      emitFrame(session, sim); // 预列一级条目：首帧立即给出
      ensureTimer();
      return null;
    }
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
      // 与后端一致：切换预览根后立即补一帧（暂停时同样生效）
      const sim = sims.get(session);
      if (sim) {
        sim.previewRoot = (args.rootId as number) || 0;
        emitFrame(session, sim);
      }
      return null;
    }
    case "set_viewport":
      viewport = {
        width: (args.width as number) || 1280,
        height: (args.height as number) || 720,
      };
      return null;
    case "set_show_flags": {
      flags.set(session, { free: !!args.free, unacc: !!args.unaccessible });
      const sim = sims.get(session);
      if (sim) emitFrame(session, sim);
      return null;
    }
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
