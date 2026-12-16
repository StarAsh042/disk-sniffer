<script lang="ts">
  import { onMount } from "svelte";
  import { layoutTree, nodePath, setViewport } from "./api";
  import { fmtBytes, fmtPct } from "./format";
  import {
    blockColor,
    extensionColors,
    fileExt,
    type Appearance,
  } from "./appearance";
  import type { RectNode, ScanFrame, ScanProgress } from "./types";

  type Props = {
    /** 所属会话 id：API 调用与会话缓存按此隔离 */
    sessionId: string;
    rootId: number;
    depth: number;
    /** 重新扫描的代号：变化时强制重新布局 */
    scanGen: number;
    /** 扫描进行中：渲染实时预览帧并限制交互 */
    scanning: boolean;
    /** 扫描线程推送的实时预览帧 */
    preview: ScanFrame | null;
    /** 扫描进度（MFT 直读等没有预览帧的阶段用它提示） */
    progress: ScanProgress | null;
    /** 可用空间 / 不可访问空间显示开关（后端布局已过滤，变化触发重布局） */
    showFree: boolean;
    showUnacc: boolean;
    /** 文本过滤：*.jpg、>100MB，逗号分隔，仅影响显示 */
    filterText: string;
    /** 外观设置（着色方法预设 + 自定义基色） */
    appearance: Appearance;
    onDrill: (r: RectNode) => void;
    onUp: () => void;
  };
  let {
    sessionId,
    rootId,
    depth,
    scanGen,
    scanning,
    preview,
    progress,
    showFree,
    showUnacc,
    filterText,
    appearance,
    onDrill,
    onUp,
  }: Props = $props();

  let wrap = $state<HTMLDivElement>();
  let canvas = $state<HTMLCanvasElement>();
  let rects = $state<RectNode[]>([]);
  let hover = $state<RectNode | null>(null);
  let tip = $state<{ x: number; y: number; rect: RectNode; path: string } | null>(null);
  let lastPointer: { x: number; y: number } | null = null;

  /** 实际绘制的矩形（含补间几何与淡入透明度） */
  type DrawRect = RectNode & { alpha: number };
  let viewRects = $state<DrawRect[]>([]);
  let animRaf = 0;

  const pathCache = new Map<number, string>();
  let layoutSeq = 0;
  let raf = 0;

  onMount(() => {
    const ro = new ResizeObserver(() => {
      syncViewport();
      scheduleLayout();
    });
    ro.observe(wrap!);
    return () => {
      ro.disconnect();
      cancelAnimationFrame(raf);
    };
  });

  // 视口尺寸同步给后端（实时预览帧按此布局），防抖 150ms
  let viewportTimer: ReturnType<typeof setTimeout> | null = null;
  function syncViewport(): void {
    if (!wrap) return;
    if (viewportTimer) clearTimeout(viewportTimer);
    viewportTimer = setTimeout(() => {
      if (!wrap) return;
      void setViewport(sessionId, wrap.clientWidth, wrap.clientHeight);
    }, 150);
  }

  async function relayout(): Promise<void> {
    if (scanning) return; // 扫描中由预览帧驱动，避免与帧竞争导致卡顿
    const seq = ++layoutSeq;
    const w = wrap?.clientWidth ?? 0;
    const h = wrap?.clientHeight ?? 0;
    if (rootId < 0 || w < 20 || h < 20) {
      rects = [];
      return;
    }
    try {
      const r = await layoutTree(sessionId, rootId, w, h, depth);
      if (seq === layoutSeq) {
        rects = r;
        hover = null;
        tip = null;
      }
    } catch (e) {
      console.error(e);
      if (seq === layoutSeq) rects = [];
    }
  }

  // 合并同一帧内的多次布局请求；页面不可见时 rAF 不触发，改为直接布局以保证状态一致
  function scheduleLayout(): void {
    cancelAnimationFrame(raf);
    if (document.visibilityState === "hidden") {
      void relayout();
      return;
    }
    raf = requestAnimationFrame(() => void relayout());
  }

  // sessionId / rootId / depth / scanGen / scanning 变化 → 重新布局
  $effect(() => {
    void sessionId;
    void rootId;
    void depth;
    void scanGen;
    void scanning;
    pathCache.clear();
    playViewTransition();
    if (!scanning) scheduleLayout();
  });

  // 进入/返回的层级过渡：短促缩放 + 淡入（尊重系统减少动态偏好）
  function playViewTransition(): void {
    if (!canvas) return;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    canvas.classList.remove("view-anim");
    void canvas.offsetWidth;
    canvas.classList.add("view-anim");
  }
  // 扫描中的实时预览帧直接驱动画布；悬停/tooltip 跨帧保持（按最后鼠标位置重算）
  $effect(() => {
    const f = preview;
    if (scanning && f) {
      rects = f.rects;
      if (lastPointer) {
        const r = rectAt(lastPointer.x, lastPointer.y);
        hover = r;
        if (r) {
          tip = {
            x: Math.min(lastPointer.x + 14, (wrap?.clientWidth ?? 0) - 260),
            y: Math.min(lastPointer.y + 16, (wrap?.clientHeight ?? 0) - 92),
            rect: r,
            path: r.provisional ? "" : pathFor(r.id),
          };
        } else {
          tip = null;
        }
      } else {
        hover = null;
        tip = null;
      }
    }
  });
  // 显示开关变化 → 重新布局（后端 layout_tree/预览帧按开关过滤）
  $effect(() => {
    void showFree;
    void showUnacc;
    if (!scanning) scheduleLayout();
  });
  // 绘制矩形（补间输出）/悬停/外观变化 → 重绘
  $effect(() => {
    void viewRects;
    void hover;
    void appearance;
    draw();
  });

  // ---------- 文本过滤（通配符 + 大小阈值，仅影响显示） ----------

  function compileFilter(text: string): ((r: RectNode) => boolean) | null {
    const parts = text
      .split(/[，,]/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (parts.length === 0) return null;
    const unit: Record<string, number> = { B: 1, KB: 1024, MB: 1024 ** 2, GB: 1024 ** 3, TB: 1024 ** 4 };
    const matchers = parts.map((p) => {
      const gt = p.match(/^>\s*([\d.]+)\s*(B|KB|MB|GB|TB)$/i);
      if (gt) {
        const n = parseFloat(gt[1]) * (unit[gt[2].toUpperCase()] ?? 1);
        return (r: RectNode) => r.size > n;
      }
      const lt = p.match(/^<\s*([\d.]+)\s*(B|KB|MB|GB|TB)$/i);
      if (lt) {
        const n = parseFloat(lt[1]) * (unit[lt[2].toUpperCase()] ?? 1);
        return (r: RectNode) => r.size < n;
      }
      if (p.includes("*") || p.includes("?")) {
        const re = new RegExp(
          "^" + p.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".") + "$",
          "i",
        );
        return (r: RectNode) => re.test(r.name);
      }
      const lower = p.toLowerCase();
      return (r: RectNode) => r.name.toLowerCase().includes(lower);
    });
    return (r: RectNode) => matchers.some((m) => m(r));
  }

  const displayRects = $derived.by(() => {
    const matcher = compileFilter(filterText);
    if (!matcher) return rects;
    return rects.filter((r) => r.depth === 0 || matcher(r));
  });

  // ---------- 方块补间与淡入动画（150ms，rAF 驱动） ----------

  // 上一绘制帧的几何（非响应式快照，避免 effect 反馈环）
  const lastDrawn = new Map<number, { x: number; y: number; w: number; h: number }>();
  let lastTarget: RectNode[] = [];

  /** 面积小于该值（px²，按画布再放大）的方块不做补间：它们占比极小，动画看不出来还拖慢每帧 */
  const MORPH_MIN_AREA = 400;
  const MORPH_MIN_SHARE = 0.0008;

  function applyFinal(target: RectNode[]): void {
    viewRects = target.map((r) => ({ ...r, alpha: 1 }));
    for (const r of target) lastDrawn.set(r.id, { x: r.x, y: r.y, w: r.w, h: r.h });
  }

  function startMorph(target: RectNode[]): void {
    lastTarget = target;
    cancelAnimationFrame(animRaf);
    // 页面不可见时 rAF 被暂停：直接落最终态（回前台由 visibilitychange 重放）
    if (document.visibilityState !== "visible") {
      applyFinal(target);
      return;
    }
    // 小方块直接落最终态：只给看得见的大块做补间，避免大量细碎元素每帧插值造成卡顿
    const canvasArea = Math.max(1, (wrap?.clientWidth ?? 0) * (wrap?.clientHeight ?? 0));
    const minArea = Math.max(MORPH_MIN_AREA, canvasArea * MORPH_MIN_SHARE);
    const animated = new Set<number>();
    const starts = new Map<number, { x: number; y: number; w: number; h: number; a: number }>();
    for (const r of target) {
      if (r.w * r.h < minArea) {
        lastDrawn.set(r.id, { x: r.x, y: r.y, w: r.w, h: r.h });
        continue;
      }
      animated.add(r.id);
      const p = lastDrawn.get(r.id);
      starts.set(
        r.id,
        p
          ? { x: p.x, y: p.y, w: p.w, h: p.h, a: 1 }
          : { x: r.x + r.w * 0.2, y: r.y + r.h * 0.2, w: Math.max(0, r.w * 0.6), h: Math.max(0, r.h * 0.6), a: 0 },
      );
    }
    const t0 = performance.now();
    const step = (): void => {
      const t = Math.min(1, (performance.now() - t0) / 150);
      const e = 1 - Math.pow(1 - t, 3);
      const out: DrawRect[] = target.map((r) => {
        if (!animated.has(r.id)) return { ...r, alpha: 1 };
        const s = starts.get(r.id) ?? { x: r.x, y: r.y, w: r.w, h: r.h, a: 1 };
        return {
          ...r,
          x: s.x + (r.x - s.x) * e,
          y: s.y + (r.y - s.y) * e,
          w: s.w + (r.w - s.w) * e,
          h: s.h + (r.h - s.h) * e,
          alpha: s.a + (1 - s.a) * e,
        };
      });
      viewRects = out;
      for (const r of out) lastDrawn.set(r.id, { x: r.x, y: r.y, w: r.w, h: r.h });
      if (t < 1) {
        animRaf = requestAnimationFrame(step);
      }
    };
    animRaf = requestAnimationFrame(step);
  }

  // displayRects（过滤后的目标矩形）变化 → 启动补间
  $effect(() => {
    startMorph(displayRects);
  });

  // 回到前台时按最新目标重放补间（后台期间 rAF 暂停导致的半途动画在此收尾）
  $effect(() => {
    const onVis = (): void => {
      if (document.visibilityState === "visible") {
        startMorph(lastTarget);
      } else {
        // 转入后台：立即落到最终态，画布不留半途动画
        cancelAnimationFrame(animRaf);
        applyFinal(lastTarget);
      }
    };
    document.addEventListener("visibilitychange", onVis);
    return () => document.removeEventListener("visibilitychange", onVis);
  });

  // ---------- 绘制 ----------

  // 后缀 → 文件类型颜色（外观设置变化时重建）
  const extColors = $derived(extensionColors(appearance));

  function fillColor(r: RectNode, hot: boolean): string {
    if (r.kind === "free") return hot ? "#414d63" : "#2c3542";
    if (r.kind === "unaccessible") return hot ? "#5c3540" : "#43272e";
    const share = r.parentSize > 0 ? r.size / r.parentSize : 0;
    // 文件类型配色：命中后缀的文件用设定的颜色；过浅时压暗，保证标签可读
    if (!r.isDir) {
      const t = extColors.get(fileExt(r.name));
      if (t) {
        return `hsl(${t.h} ${Math.round(t.s)}% ${Math.round(Math.min(t.l, 70) + (hot ? 9 : 0))}%)`;
      }
    }
    const c = blockColor(appearance, r.depth, share, r.isDir ? "dir" : "file");
    // 待扫描目录：降低饱和度，与已有真实大小的方块区分
    const sat = r.pending ? Math.round(c.s * 0.45) : c.s;
    const light = Math.round(c.l + 8 * Math.min(1, share) + (hot ? 9 : 0));
    return `hsl(${c.h} ${sat}% ${light}%)`;
  }

  function draw(): void {
    if (!canvas || !wrap) return;
    const dpr = window.devicePixelRatio || 1;
    const w = wrap.clientWidth;
    const h = wrap.clientHeight;
    if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
      canvas.style.width = `${w}px`;
      canvas.style.height = `${h}px`;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    ctx.textBaseline = "top";
    for (const r of viewRects) {
      const hot = hover !== null && hover.id === r.id;
      ctx.globalAlpha = r.alpha;
      ctx.fillStyle = fillColor(r, hot);
      ctx.fillRect(r.x, r.y, r.w, r.h);
      ctx.strokeStyle = hot ? "#ffb648" : "rgba(6,8,12,0.65)";
      ctx.lineWidth = hot ? 2 : 1;
      ctx.strokeRect(r.x + 0.5, r.y + 0.5, Math.max(0, r.w - 1), Math.max(0, r.h - 1));
      drawLabel(ctx, r, hot);
      ctx.globalAlpha = 1;
    }
  }

  // 标签字号随方块高度连续自适应：块高 / 3，限制在 9–14px。
  // 布局为每个目录预留的标题条（后端 PAD_TOP = 22px）按 14px 上限设计：
  // 有子块的目录高度 ≥ 42px → 字号恒为 14px，名称行完整落在标题条内不被子块遮挡。
  function labelFontSize(r: RectNode): number {
    return Math.max(9, Math.min(14, Math.round(r.h / 3)));
  }

  // 超宽文本截断为「前缀…」（按码点截断，避免拆散代理对；二分减少测量次数）
  function fitText(ctx: CanvasRenderingContext2D, text: string, max: number): string {
    if (ctx.measureText(text).width <= max) return text;
    const chars = Array.from(text);
    let lo = 0;
    let hi = chars.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (ctx.measureText(`${chars.slice(0, mid).join("")}…`).width <= max) lo = mid;
      else hi = mid - 1;
    }
    return lo > 0 ? `${chars.slice(0, lo).join("")}…` : "…";
  }

  function drawLabel(ctx: CanvasRenderingContext2D, r: RectNode, hot: boolean): void {
    const fs = labelFontSize(r);
    const lineH = Math.round(fs * 1.3);
    const padX = Math.max(3, Math.round(fs * 0.36));
    // 放不下名字行（至少三个字符宽）就不画
    if (r.h < fs + 4 || r.w < fs * 3.2 + padX * 2) return;
    ctx.save();
    ctx.beginPath();
    ctx.rect(r.x + 1, r.y + 1, r.w - 2, r.h - 2);
    ctx.clip();
    ctx.font = `${fs}px 'Segoe UI', system-ui, sans-serif`;
    ctx.fillStyle = hot ? "#ffe9c4" : "rgba(235,240,250,0.92)";
    const max = r.w - padX * 2;
    const tx = r.x + padX;
    ctx.fillText(fitText(ctx, r.name, max), tx, r.y + 2);
    // 第二行（大小）：高度放得下才显示
    if (r.h >= lineH + fs + 4) {
      ctx.fillStyle = "rgba(215,224,238,0.6)";
      const sizeText = r.pending
        ? "待扫描"
        : r.kind === "unaccessible"
          ? "大小未知"
          : `${r.provisional ? "≥ " : ""}${fmtBytes(r.size)}`;
      ctx.fillText(fitText(ctx, sizeText, max), tx, r.y + 2 + lineH);
    }
    ctx.restore();
  }

  // ---------- 交互 ----------

  function rectAt(px: number, py: number): RectNode | null {
    // 数组先父后子，取最后一个命中的即是最上层（最深层）矩形
    let found: RectNode | null = null;
    for (const r of viewRects) {
      if (px >= r.x && px <= r.x + r.w && py >= r.y && py <= r.y + r.h) found = r;
    }
    return found;
  }

  function pathFor(id: number): string {
    const cached = pathCache.get(id);
    if (cached) return cached;
    void nodePath(sessionId, id).then((s) => {
      pathCache.set(id, s);
      if (tip && tip.rect.id === id) tip = { ...tip, path: s };
    });
    return "…";
  }

  function onPointerMove(ev: PointerEvent): void {
    if (!canvas || !wrap) return;
    const b = canvas.getBoundingClientRect();
    const px = ev.clientX - b.left;
    const py = ev.clientY - b.top;
    lastPointer = { x: px, y: py };
    const r = rectAt(px, py);
    if ((r?.id ?? null) !== (hover?.id ?? null)) hover = r;
    if (r) {
      tip = {
        x: Math.min(px + 14, wrap.clientWidth - 260),
        y: Math.min(py + 16, wrap.clientHeight - 92),
        rect: r,
        // 扫描中树未发布，路径不可用，由模板降级显示
        path: r.provisional ? "" : pathFor(r.id),
      };
    } else {
      tip = null;
    }
  }

  function onPointerLeave(): void {
    lastPointer = null;
    hover = null;
    tip = null;
  }

  function onClick(ev: MouseEvent): void {
    if (!canvas) return;
    const b = canvas.getBoundingClientRect();
    const r = rectAt(ev.clientX - b.left, ev.clientY - b.top);
    if (r && r.isDir) onDrill(r);
  }

  function onContextMenu(ev: MouseEvent): void {
    ev.preventDefault();
    onUp();
  }
</script>

<div bind:this={wrap} class="treemap-wrap" class:empty={rects.length === 0}>
  <canvas
    bind:this={canvas}
    onpointermove={onPointerMove}
    onpointerleave={onPointerLeave}
    onclick={onClick}
    oncontextmenu={onContextMenu}
  ></canvas>

  {#if tip}
    <div class="tip" style="left:{tip.x}px;top:{tip.y}px">
      <div class="tip-name">{tip.rect.name}</div>
      {#if tip.rect.kind === "free"}
        <div class="tip-row">磁盘可用空间 {fmtBytes(tip.rect.size)}</div>
        <div class="tip-row muted">扫描启动时的快照值，不计入目录总量</div>
      {:else if tip.rect.kind === "unaccessible"}
        <div class="tip-row">不可访问区域</div>
        <div class="tip-row muted">权限不足，大小未知</div>
      {:else if tip.rect.pending}
        <div class="tip-row">待扫描</div>
        <div class="tip-row muted">已发现、尚未开始扫描 · 大小未知</div>
      {:else}
        <div class="tip-row">
          {tip.rect.provisional ? "≥ " : ""}{fmtBytes(tip.rect.size)}{tip.rect.parentSize > 0 ? ` · 占父目录 ${fmtPct(tip.rect.size, tip.rect.parentSize)}` : ""}
        </div>
        {#if tip.rect.provisional}
          <div class="tip-row muted">扫描中 · 完整路径完成后可用</div>
        {:else}
          <div class="tip-row muted">{tip.path}</div>
        {/if}
      {/if}
    </div>
  {/if}

  {#if scanning}
    <div class="scan-badge">
      {preview ? "🔍 扫描中 · 实时预览" : progress ? "🔍 扫描中 · 正在建立文件树" : "🔍 扫描中 · 实时预览已关闭"}
    </div>
  {/if}

  {#if filterText.trim()}
    <div class="filter-chip">过滤命中 {Math.max(0, displayRects.length - 1)} / {Math.max(0, rects.length - 1)}</div>
  {/if}
</div>

<style>
  .treemap-wrap {
    position: absolute;
    inset: 0;
    overflow: hidden;
  }
  canvas {
    display: block;
  }
  :global(.treemap-wrap canvas.view-anim) {
    animation: view-in 120ms ease-out;
  }
  @keyframes view-in {
    from {
      opacity: 0.25;
      transform: scale(0.985);
    }
    to {
      opacity: 1;
      transform: scale(1);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    :global(.treemap-wrap canvas.view-anim) {
      animation: none;
    }
  }
  .scan-badge {
    position: absolute;
    top: 10px;
    right: 10px;
    z-index: 5;
    padding: 3px 12px;
    background: rgba(20, 26, 36, 0.88);
    border: 1px solid var(--border);
    border-radius: 999px;
    color: var(--accent);
    font-size: 11px;
    pointer-events: none;
  }
  .filter-chip {
    position: absolute;
    top: 10px;
    left: 10px;
    z-index: 5;
    padding: 3px 12px;
    background: rgba(20, 26, 36, 0.88);
    border: 1px solid var(--border);
    border-radius: 999px;
    color: var(--muted);
    font-size: 11px;
    pointer-events: none;
  }
  .treemap-wrap.empty canvas {
    cursor: default;
  }
  .tip {
    position: absolute;
    z-index: 10;
    max-width: 320px;
    padding: 8px 10px;
    background: rgba(14, 17, 23, 0.96);
    border: 1px solid var(--border);
    border-radius: 8px;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.45);
    pointer-events: none;
  }
  .tip-name {
    font-weight: 600;
    margin-bottom: 2px;
    word-break: break-all;
  }
  .tip-row {
    color: var(--accent);
  }
  .tip-row.muted {
    color: var(--muted);
    font-size: 11px;
    word-break: break-all;
  }
</style>
