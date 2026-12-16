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
// （大小未知，布局时按父目录的 0.5% 给最小可见面积，与后端一致）
const freeId = nodes.length;
nodes.push({ name: "可用空间", parent: 0, kind: "free", size: 4.3e11, children: [], pending: false });
nodes[0].children.push(freeId);
const unaccId = nodes.length;
nodes.push({ name: "不可访问区域", parent: 0, kind: "unaccessible", size: 0, children: [], pending: false });
nodes[0].children.push(unaccId);

// ---------- squarify 的 TS 移植（与 layout.rs 保持一致） ----------

interface R {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** 归一化面积后的一个子块 */
interface Slot {
  id: number;
  area: number;
  /** 末尾伪块（可用空间 / 不可访问） */
  trailing: boolean;
}

/** 排好序但尚未换算成坐标的一行 */
interface Row {
  items: Slot[];
  area: number;
  /** 起行时剩余矩形的长边：之后评估「并入这一行」时要用同一个值 */
  span: number;
}

/** 末尾排序级别：普通条目 0；可用空间 1；不可访问 2——伪块不论大小都排在最后 */
function trailingRank(kind: MockKind): number {
  return kind === "free" ? 1 : kind === "unaccessible" ? 2 : 0;
}

/** 伪块的落脚处：并入当前行 / 并入最后一个普通行 / 另起一行 / 当前行并回上一行后再另起一行 /
 *  当前行连同伪块一起并回上一行 */
type Spot = "cur" | "lastReal" | "new" | "merge" | "mergeJoin";

/** 细条惩罚系数：方块的「难看程度」= 长宽比 + 该系数 / 最短边像素数（几个像素宽的细条
 *  在长宽比上和宽带差不多，实际既看不清也点不中，所以额外扣分） */
const SLIVER_PENALTY = 400;

function thickness(row: Row): number {
  return row.area / row.span;
}

/** 行里有没有看得见的普通条目——不足半像素宽的条目怎么放都看不见，不算数 */
function showsReal(row: Row): boolean {
  const t = thickness(row);
  return t >= 0.5 && row.items.some((s) => !s.trailing && s.area >= 0.5 * t);
}

/** 行内单个矩形的长宽比：沿行方向长 a / t，垂直行方向长 t（t = total / span） */
function itemRatio(a: number, total: number, span: number): number {
  if (total <= 0 || span <= 0) return Infinity;
  const x = (a * span * span) / (total * total);
  return x > 1 ? x : 1 / x;
}

/** 一行矩形里最差的长宽比；不足半像素宽的条目看不见，不计 */
function rowRatio(row: Slot[], total: number, span: number): number {
  if (total <= 0 || span <= 0) return Infinity;
  const t = total / span;
  return row
    .filter((s) => s.area >= 0.5 * t)
    .reduce((worst, s) => Math.max(worst, itemRatio(s.area, total, span)), 0);
}

/** 在一行里追加一个矩形后，这一行的最差长宽比 */
function worstRatio(row: Slot[], newA: number, total: number, span: number): number {
  return Math.max(rowRatio(row, total, span), itemRatio(newA, total, span));
}

/** 一个方块的「难看程度」：长宽比 + 细条惩罚，再按大小打折（占整块区域 x% 的方块只算 x / 0.5 的份量）；
 *  unit 即整块区域的 0.5%（不可访问的最小可见面积） */
function blockScore(a: number, total: number, span: number, unit: number): number {
  const t = total / span;
  const weight = Math.min(1, a / unit);
  return (itemRatio(a, total, span) + SLIVER_PENALTY / Math.min(a / t, t)) * weight;
}

/** 一行里最难看的方块得分；只用于给末尾伪块挑落脚处 */
function rowScore(row: Slot[], total: number, span: number, unit: number): number {
  if (total <= 0 || span <= 0) return Infinity;
  const t = total / span;
  return row
    // 不足半像素的条目怎么放都看不见，不参与评分（整行不足半像素厚同理）
    .filter((s) => t >= 0.5 && s.area >= 0.5 * t)
    .reduce((worst, s) => Math.max(worst, blockScore(s.area, total, span, unit)), 0);
}

/**
 * 与 layout.rs 的 squarify 相同：items 的顺序即布局顺序（大的在前、伪块在末尾）。
 * 伪块在「当前行 / 最后一个普通行 / 另起一行 / 并回上一行」之间择优，
 * 标准是尾部几行里最难看的方块（rowScore）尽可能不难看。
 */
function squarify(
  items: { id: number; size: number; rank: number }[],
  x: number,
  y: number,
  w: number,
  h: number,
): [number, R][] {
  if (!items.length || w <= 0 || h <= 0) return [];
  const total = items.reduce((s, it) => s + it.size, 0);
  const area = w * h;
  let slots: Slot[] = items.map((it) => ({
    id: it.id,
    area: total <= 0 ? area / items.length : it.size === 0 ? total * 1e-9 : it.size,
    trailing: it.rank > 0,
  }));
  const sum = slots.reduce((s, p) => s + p.area, 0);
  slots = slots.map((p) => ({ ...p, area: (p.area * area) / sum }));
  // 连半像素见方都占不到的条目（零大小文件等）怎么摆都看不见，不参与布局
  slots = slots.filter((p) => p.area >= 0.25);
  const kept = slots.reduce((s, p) => s + p.area, 0);
  if (kept <= 0) return [];
  slots = slots.map((p) => ({ ...p, area: (p.area * area) / kept }));
  // 评分用的面积单位：整块区域的 0.5%（不可访问的最小可见面积）
  const unit = area / 200;

  // 第一遍：组行。行沿剩余矩形的长边铺开，厚度 = 行面积 / 长边。
  const rows: Row[] = [];
  let i = 0;
  // 当前行刚因「连同伪块并回上一行」而空出：后续伪块可以继续跟进那一行，而不是直接另起一行
  let merged = false;
  nextRow: while (i < slots.length) {
    // 已提交的各行铺开之后剩余的矩形（伪块可能改写前面的行，所以每次重算）
    let rw = w;
    let rh = h;
    for (const r of rows) {
      const t = r.area / Math.max(rw, rh);
      if (rw >= rh) rh -= t;
      else rw -= t;
    }
    if (rw <= 0.5 || rh <= 0.5) break;
    const horiz = rw >= rh;
    const span = horiz ? rw : rh;
    const row: Row = { items: [], area: 0, span };
    let best = Infinity;
    while (i < slots.length) {
      const slot = slots[i];
      if (!slot.trailing) {
        const joined = row.area + slot.area;
        // 不足半像素宽的条目直接收下：它看不见，也不该左右这一行的取舍
        if (slot.area < (0.5 * joined) / span) {
          row.items.push(slot);
          row.area = joined;
          i++;
          continue;
        }
        const wr = worstRatio(row.items, slot.area, joined, span);
        if (row.items.length && wr > best) break;
        best = wr;
        row.items.push(slot);
        row.area = joined;
        i++;
        continue;
      }
      const empty = row.items.length === 0;
      if (empty && !merged) {
        // 行首：此前已判定它另起一行（或根本没有普通行），直接落座
        row.items.push(slot);
        row.area += slot.area;
        i++;
        continue;
      }
      // 伪块择优：逐个评估候选落脚处，取代价最小的（代价相同取先评估的）
      const a = slot.area;
      const withIt = [...row.items, slot];
      const curScore = empty ? 0 : rowScore(row.items, row.area, span, unit);
      let real = -1;
      for (let k = rows.length - 1; k >= 0 && real < 0; k--) if (showsReal(rows[k])) real = k;
      // 当前行只剩看不见的发丝条目：并回上一个普通行——它们反正看不见，
      // 留着反而会在铺矩形时因不足半像素被整行丢掉
      if (!empty && thickness(row) < 0.5 && row.items.some((s) => !s.trailing) && real >= 0) {
        rows[real].items.push(...row.items);
        rows[real].area += row.area;
        merged = true;
        continue nextRow;
      }
      const realScore = real >= 0 ? rowScore(rows[real].items, rows[real].area, rows[real].span, unit) : 0;
      // 当前行提交后剩余矩形的长边：伪块另起一行时只有这块地方可用
      const nextSpan = horiz ? Math.max(rw, rh - thickness(row)) : Math.max(rh, rw - thickness(row));
      const alone = blockScore(a, a, nextSpan, unit);
      // 排在它之后的伪块（通常是个头更小的不可访问块）能落在哪一行取决于它的去处，
      // 所以评估时要连它们一起算，免得它给自己挑了好位置，却把追随者挤成细条。
      const followers = slots.slice(i + 1);
      const fArea = followers.reduce((s, p) => s + p.area, 0);
      const withAll = [...withIt, ...followers];
      // 它另起一行时追随者的着落：跟进新行（视作一个整块）或并入最后一个普通行，取较好的
      const followersCost = (intoMerged: boolean): number => {
        if (!followers.length) return 0;
        const withItRow = blockScore(a + fArea, a + fArea, nextSpan, unit);
        const last = rows[real];
        const tail = intoMerged ? [...last.items, ...row.items, ...followers] : [...last.items, ...followers];
        const area = last.area + fArea + (intoMerged ? row.area : 0);
        return Math.min(withItRow, rowScore(tail, area, last.span, unit));
      };

      let bestCost = Infinity;
      let spot: Spot = "cur";
      const consider = (cost: number, s: Spot) => {
        if (cost < bestCost) {
          bestCost = cost;
          spot = s;
        }
      };
      if (!empty) consider(Math.max(rowScore(withAll, row.area + a + fArea, span, unit), realScore), "cur");
      if (real >= 0) {
        const last = rows[real];
        const toReal = rowScore([...last.items, slot], last.area + a, last.span, unit);
        if (empty) {
          // 当前行刚因「并入上一行」而空出：后续伪块可以继续跟进那一行
          consider(toReal, "lastReal");
          consider(Math.max(realScore, alone), "new");
        } else if (showsReal(row)) {
          // 当前行有看得见的普通条目：它自己也算尾部的一部分，另起一行时保持原样
          consider(Math.max(curScore, realScore, alone, followersCost(false)), "new");
          const tailArea = last.area + row.area;
          consider(
            Math.max(
              rowScore([...last.items, ...row.items], tailArea, last.span, unit),
              alone,
              followersCost(true),
            ),
            "merge",
          );
          consider(
            rowScore([...last.items, ...row.items, slot, ...followers], tailArea + a + fArea, last.span, unit),
            "mergeJoin",
          );
        } else {
          consider(Math.max(toReal, curScore), "lastReal");
          consider(Math.max(curScore, realScore, alone), "new");
        }
      } else {
        consider(Math.max(curScore, alone), "new");
      }
      if (spot === "cur") {
        row.items = withIt;
        row.area += a;
        i++;
      } else if (spot === "lastReal") {
        rows[real].items.push(slot);
        rows[real].area += a;
        i++;
      } else if (spot === "new") {
        if (!empty) break;
        // 刚空出来的行由它重新起头
        row.items.push(slot);
        row.area += a;
        merged = false;
        i++;
      } else if (spot === "merge") {
        rows[real].items.push(...row.items);
        rows[real].area += row.area;
        continue nextRow; // 前面的行变厚了，按新的剩余矩形重新起行
      } else {
        rows[real].items.push(...row.items, slot);
        rows[real].area += row.area + a;
        merged = true;
        i++;
        continue nextRow; // 当前行已空出，按新的剩余矩形重新评估后续伪块
      }
    }
    if (!row.items.length) break;
    rows.push(row);
  }

  // 第二遍：逐行铺满矩形
  const out: [number, R][] = [];
  let rx = x;
  let ry = y;
  let rw = w;
  let rh = h;
  for (const row of rows) {
    if (rw <= 0.5 || rh <= 0.5) break;
    const horiz = rw >= rh;
    const span = horiz ? rw : rh;
    const t = row.area / span;
    if (horiz) {
      let cx = rx;
      for (const s of row.items) {
        const cw = s.area / t;
        out.push([s.id, { x: cx, y: ry, w: cw, h: t }]);
        cx += cw;
      }
      ry += t;
      rh -= t;
    } else {
      let cy = ry;
      for (const s of row.items) {
        const ch = s.area / t;
        out.push([s.id, { x: rx, y: cy, w: t, h: ch }]);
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
    let kids = n.children
      .filter((c) => {
        const k = tree[c].kind;
        return k === "free" ? showFree : k === "unaccessible" ? showUnacc : true;
      })
      .map((c) => {
        const nd = tree[c];
        // 不可访问区域大小未知：先给父目录总量的 0.5% 作下界，占位算完后再按本层总量补足
        const size = nd.kind === "unaccessible" && nd.size === 0 ? Math.max(1, Math.floor(n.size / 200)) : nd.size;
        return { id: c, size, rank: trailingRank(nd.kind) };
      });
    // 待扫描目录占位（同 layout.rs）：优先取「已开始扫描的兄弟目录」的平均大小；
    // 一个目录都还没开始时，把其余已知条目的总量平分给它们
    if (kids.some((k) => tree[k.id].pending)) {
      let dirSum = 0;
      let dirCnt = 0;
      let allSum = 0;
      let pendingCnt = 0;
      for (const k of kids) {
        const nd = tree[k.id];
        allSum += k.size;
        if (nd.pending) pendingCnt++;
        else if (nd.kind === "dir") {
          dirSum += k.size;
          dirCnt++;
        }
      }
      const placeholder =
        dirCnt > 0 && dirSum > 0
          ? Math.floor(dirSum / dirCnt)
          : Math.max(1, Math.floor(allSum / Math.max(1, pendingCnt)));
      kids = kids.map((k) => (tree[k.id].pending ? { ...k, size: placeholder } : k));
    }
    // 不可访问区域大小未知：至少占本层布局总量的 0.5%（与 squarify 的评分单位一致），
    // 可用空间与待扫描占位把总量撑大时也保证它看得见、不被挤成细条
    const knownTotal = kids.reduce(
      (s, k) => s + (tree[k.id].kind === "unaccessible" && tree[k.id].size === 0 ? 0 : k.size),
      0,
    );
    const minVisible = Math.max(1, Math.floor(knownTotal / 200));
    kids = kids.map((k) =>
      tree[k.id].kind === "unaccessible" && tree[k.id].size === 0
        ? { ...k, size: Math.max(k.size, minVisible) }
        : k,
    );
    // 排列顺序：普通条目按大小降序在前；可用空间、不可访问不论大小都固定排在末尾
    kids.sort((a, b) => a.rank - b.rank || b.size - a.size);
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
let frameIntervalMs = 500;
interface Sim {
  tick: number;
  frames: number;
  path: string;
  paused: boolean;
  previewRoot: number;
}
const sims = new Map<string, Sim>();
const flags = new Map<string, { free: boolean; unacc: boolean }>();
/** 浏览器里模拟「一键安装到 DSH」之后的状态（连接指示灯变绿） */
let mockMcpInstalled = false;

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
  // 演示用占位路径：不写本机真实的用户目录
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
    case "largest_files": {
      const limit = (args.limit as number) || 100;
      return nodes
        .map((n, id) => ({ n, id }))
        .filter(({ n }) => n.kind === "file")
        .sort((a, b) => b.n.size - a.n.size)
        .slice(0, limit)
        .map(({ n, id }) => ({ id, name: n.name, path: mockPath(id), size: n.size, parentId: n.parent }));
    }
    case "node_ancestors": {
      const chain: { id: number; name: string }[] = [];
      let cur = args.id as number;
      while (cur >= 0) {
        chain.push({ id: cur, name: nodes[cur].name });
        cur = nodes[cur].parent;
      }
      return chain.reverse();
    }
    case "reveal_node":
      console.warn("[mock] reveal_node", args.id);
      return null;
    // ---------- MCP 接入（浏览器里模拟安装与连接指示灯） ----------
    case "mcp_setup":
      return {
        serverPath: "C:\\Program Files\\Disk Sniffer\\disk-sniffer-mcp.exe",
        dshCommand:
          'dsh-panel mcp add --name disk-sniffer --stdio --command "C:\\Program Files\\Disk Sniffer\\disk-sniffer-mcp.exe" --profile desktop',
        dshAvailable: true,
        dshDetected: true,
        dshProfile: "desktop",
      };
    case "mcp_status":
      return mockMcpInstalled
        ? {
            alive: true,
            pid: 1234,
            serverVersion: "mock",
            clientName: "DSH Mock",
            clientVersion: "0.2.3",
            lastSeenMsAgo: 120,
          }
        : null;
    case "install_mcp_dsh":
      mockMcpInstalled = true;
      return "（浏览器 Mock）已模拟写入 DSH 配置\nSkill 已安装：%USERPROFILE%\\.dsh\\skills\\disk-sniffer\\SKILL.md";
    case "mcp_skill_content":
      return "---\nname: disk-sniffer\ndescription: 磁盘空间分析（Mock）\n---\n\n# Disk Sniffer\n\n用 scan_directory 扫描，再用 get_summary / list_entries / find_files / get_largest_files 查询。\n";
    // ---------- 软件更新（浏览器里模拟） ----------
    case "check_update":
      return localStorage.getItem("dsniffer.mockUpdate") === "1"
        ? {
            current: "1.2.0",
            version: "1.3.0",
            notes: "演示更新：新增示例功能。",
            url: "https://example.invalid/Disk.Sniffer_1.3.0_x64-setup.exe",
            sha256: "0".repeat(64),
            assetName: "Disk.Sniffer_1.3.0_x64-setup.exe",
            source: "mock",
          }
        : null;
    case "download_update":
      return "C:\\Users\\Example\\AppData\\Local\\Temp\\disk-sniffer-update\\demo-setup.exe";
    case "install_update":
      return null;
    default:
      throw new Error(`未知命令：${cmd}`);
  }
}
