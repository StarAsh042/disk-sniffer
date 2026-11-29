<script lang="ts">
  import { onMount } from "svelte";
  import { layoutTree, nodePath, setViewport } from "./api";
  import { fmtBytes, fmtPct } from "./format";
  import { blockColor, type Appearance } from "./appearance";
  import type { RectNode, ScanFrame } from "./types";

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
    /** 可用空间 / 不可访问空间显示开关（后端布局已过滤，变化触发重布局） */
    showFree: boolean;
    showUnacc: boolean;
    /** 文本过滤：*.jpg、>100MB，逗号分隔，仅影响显示 */
    filterText: string;
    /** 外观设置（颜色预设/基色/填充风格/圆角描边字号间隙） */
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
  const prevGeom = new Map<number, { x: number; y: number; w: number; h: number; a: number }>();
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
  // 绘制矩形（补间输出）或悬停变化 → 重绘
  $effect(() => {
    void viewRects;
    void hover;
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
    const t0 = performance.now();
    const starts = new Map<number, { x: number; y: number; w: number; h: number; a: number }>();
    for (const r of target) {
      const p = lastDrawn.get(r.id);
      starts.set(
        r.id,
        p
          ? { x: p.x, y: p.y, w: p.w, h: p.h, a: 1 }
          : { x: r.x + r.w * 0.2, y: r.y + r.h * 0.2, w: Math.max(0, r.w * 0.6), h: Math.max(0, r.h * 0.6), a: 0 },
      );
    }
    const step = (): void => {
      const t = Math.min(1, (performance.now() - t0) / 150);
      const e = 1 - Math.pow(1 - t, 3);
      const out: DrawRect[] = target.map((r) => {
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

  function fillColor(r: RectNode, hot: boolean): string {
    if (r.kind === "free") return hot ? "#414d63" : "#2c3542";
    if (r.kind === "unaccessible") return hot ? "#5c3540" : "#43272e";
    const share = r.parentSize > 0 ? r.size / r.parentSize : 0;
    const c = blockColor(appearance, r.depth, share, r.isDir ? "dir" : "file");
    const light = Math.round(c.l + (appearance.fill === "flat" ? 0 : 8 * Math.min(1, share)) + (hot ? 9 : 0));
    return `hsl(${c.h} ${c.s}% ${light}%)`;
  }

  // 网点 / 斜纹填充图案（按外观惰性生成）
  let dotPattern: CanvasPattern | null = null;
  let stripePattern: CanvasPattern | null = null;
  function patternFor(ctx: CanvasRenderingContext2D, kind: "dots" | "stripe"): CanvasPattern | null {
    if (kind === "dots" && dotPattern) return dotPattern;
    if (kind === "stripe" && stripePattern) return stripePattern;
    const c = document.createElement("canvas");
    c.width = 8;
    c.height = 8;
    const p = c.getContext("2d");
    if (!p) return null;
    p.strokeStyle = "rgba(255,255,255,0.16)";
    p.fillStyle = "rgba(255,255,255,0.20)";
    if (kind === "dots") {
      p.beginPath();
      p.arc(2, 2, 1, 0, Math.PI * 2);
      p.fill();
      p.beginPath();
      p.arc(6, 6, 1, 0, Math.PI * 2);
      p.fill();
    } else {
      p.lineWidth = 1.5;
      p.beginPath();
      p.moveTo(-2, 6);
      p.lineTo(6, -2);
      p.moveTo(2, 10);
      p.lineTo(10, 2);
      p.stroke();
    }
    const pat = ctx.createPattern(c, "repeat");
    if (kind === "dots") dotPattern = pat;
    else stripePattern = pat;
    return pat;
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

  function drawLabel(ctx: CanvasRenderingContext2D, r: RectNode, hot: boolean): void {
    if (r.w < 46 || r.h < 14) return;
    ctx.save();
    ctx.beginPath();
    ctx.rect(r.x + 1, r.y + 1, r.w - 2, r.h - 2);
    ctx.clip();
    ctx.font = "11px 'Segoe UI', system-ui, sans-serif";
    ctx.fillStyle = hot ? "#ffe9c4" : "rgba(235,240,250,0.92)";
    const max = r.w - 8;
    if (ctx.measureText(r.name).width > max) {
      let t = r.name;
      while (t.length > 1 && ctx.measureText(`${t}…`).width > max) t = t.slice(0, -1);
      ctx.fillText(`${t}…`, r.x + 4, r.y + 2);
    } else {
      ctx.fillText(r.name, r.x + 4, r.y + 2);
    }
    if (r.h >= 28) {
      ctx.fillStyle = "rgba(215,224,238,0.6)";
      const sizeText =
        r.kind === "unaccessible" ? "大小未知" : `${r.provisional ? "≥ " : ""}${fmtBytes(r.size)}`;
      ctx.fillText(sizeText, r.x + 4, r.y + 15);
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
    <div class="scan-badge">{preview ? "🔍 扫描中 · 实时预览" : "🔍 扫描中 · 实时预览已关闭"}</div>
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
