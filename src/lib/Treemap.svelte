<script lang="ts">
  import { onMount } from "svelte";
  import { layoutTree, nodePath, revealNode } from "./api";
  import { fmtBytes, fmtPct } from "./format";
  import type { RectNode } from "./types";

  type Props = {
    rootId: number;
    depth: number;
    /** 重新扫描的代号：变化时强制重新布局 */
    scanGen: number;
    onDrill: (r: RectNode) => void;
    onUp: () => void;
  };
  let { rootId, depth, scanGen, onDrill, onUp }: Props = $props();

  let wrap = $state<HTMLDivElement>();
  let canvas = $state<HTMLCanvasElement>();
  let rects = $state<RectNode[]>([]);
  let hover = $state<RectNode | null>(null);
  let tip = $state<{ x: number; y: number; rect: RectNode; path: string } | null>(null);
  let menu = $state<{ x: number; y: number; rect: RectNode; path: string } | null>(null);

  const pathCache = new Map<number, string>();
  let layoutSeq = 0;
  let raf = 0;

  onMount(() => {
    const ro = new ResizeObserver(() => scheduleLayout());
    ro.observe(wrap!);
    return () => {
      ro.disconnect();
      cancelAnimationFrame(raf);
    };
  });

  async function relayout(): Promise<void> {
    const seq = ++layoutSeq;
    const w = wrap?.clientWidth ?? 0;
    const h = wrap?.clientHeight ?? 0;
    if (rootId < 0 || w < 20 || h < 20) {
      rects = [];
      return;
    }
    try {
      const r = await layoutTree(rootId, w, h, depth);
      if (seq === layoutSeq) {
        rects = r;
        hover = null;
        tip = null;
        menu = null;
      }
    } catch (e) {
      console.error(e);
      if (seq === layoutSeq) rects = [];
    }
  }

  function scheduleLayout(): void {
    cancelAnimationFrame(raf);
    raf = requestAnimationFrame(() => void relayout());
  }

  // rootId / depth / scanGen 变化 → 重新布局
  $effect(() => {
    void rootId;
    void depth;
    void scanGen;
    pathCache.clear();
    scheduleLayout();
  });
  // 数据或悬停变化 → 重绘
  $effect(() => {
    void rects;
    void hover;
    draw();
  });

  // ---------- 绘制 ----------

  const HUES = [210, 186, 262, 152, 28, 328];

  function fillColor(r: RectNode, hot: boolean): string {
    const share = r.parentSize > 0 ? r.size / r.parentSize : 0;
    const hue = HUES[r.depth % HUES.length];
    const light = Math.round(16 + 24 * Math.sqrt(Math.min(1, share))) + (hot ? 9 : 0);
    const sat = r.isDir ? 46 : 38;
    return `hsl(${hue} ${sat}% ${light}%)`;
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
    for (const r of rects) {
      const hot = hover !== null && hover.id === r.id;
      ctx.fillStyle = fillColor(r, hot);
      ctx.fillRect(r.x, r.y, r.w, r.h);
      ctx.strokeStyle = hot ? "#ffb648" : "rgba(6,8,12,0.65)";
      ctx.lineWidth = hot ? 2 : 1;
      ctx.strokeRect(r.x + 0.5, r.y + 0.5, Math.max(0, r.w - 1), Math.max(0, r.h - 1));
      drawLabel(ctx, r, hot);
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
      ctx.fillText(fmtBytes(r.size), r.x + 4, r.y + 15);
    }
    ctx.restore();
  }

  // ---------- 交互 ----------

  function rectAt(px: number, py: number): RectNode | null {
    // 数组先父后子，取最后一个命中的即是最上层（最深层）矩形
    let found: RectNode | null = null;
    for (const r of rects) {
      if (px >= r.x && px <= r.x + r.w && py >= r.y && py <= r.y + r.h) found = r;
    }
    return found;
  }

  function pathFor(id: number): string {
    const cached = pathCache.get(id);
    if (cached) return cached;
    void nodePath(id).then((s) => {
      pathCache.set(id, s);
      if (menu && menu.rect.id === id) menu = { ...menu, path: s };
      if (tip && tip.rect.id === id) tip = { ...tip, path: s };
    });
    return "…";
  }

  function onPointerMove(ev: PointerEvent): void {
    if (!canvas || !wrap) return;
    const b = canvas.getBoundingClientRect();
    const px = ev.clientX - b.left;
    const py = ev.clientY - b.top;
    const r = rectAt(px, py);
    if ((r?.id ?? null) !== (hover?.id ?? null)) hover = r;
    if (r) {
      tip = {
        x: Math.min(px + 14, wrap.clientWidth - 260),
        y: Math.min(py + 16, wrap.clientHeight - 92),
        rect: r,
        path: pathFor(r.id),
      };
    } else {
      tip = null;
    }
  }

  function onPointerLeave(): void {
    hover = null;
    tip = null;
  }

  function onDblClick(ev: MouseEvent): void {
    if (!canvas) return;
    const b = canvas.getBoundingClientRect();
    const r = rectAt(ev.clientX - b.left, ev.clientY - b.top);
    if (r && r.isDir) onDrill(r);
  }

  function onContextMenu(ev: MouseEvent): void {
    ev.preventDefault();
    if (!canvas) return;
    const b = canvas.getBoundingClientRect();
    const r = rectAt(ev.clientX - b.left, ev.clientY - b.top);
    if (!r) {
      menu = null;
      return;
    }
    menu = { x: ev.clientX - b.left, y: ev.clientY - b.top, rect: r, path: pathFor(r.id) };
  }

  function closeOnOutside(ev: PointerEvent): void {
    if (menu && !(ev.target as HTMLElement | null)?.closest?.(".ctxmenu")) menu = null;
  }

  function onKeydown(ev: KeyboardEvent): void {
    if (ev.key !== "Escape") return;
    if (menu) {
      menu = null;
      return;
    }
    if (tip) {
      tip = null;
      return;
    }
    onUp();
  }

  async function reveal(id: number): Promise<void> {
    try {
      await revealNode(id);
    } catch (e) {
      console.error(e);
    }
    menu = null;
  }

  async function copyPath(p: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(p);
    } catch {
      /* 剪贴板不可用时忽略 */
    }
    menu = null;
  }
</script>

<svelte:window onkeydown={onKeydown} onpointerdown={closeOnOutside} />

<div bind:this={wrap} class="treemap-wrap" class:empty={rects.length === 0}>
  <canvas
    bind:this={canvas}
    onpointermove={onPointerMove}
    onpointerleave={onPointerLeave}
    ondblclick={onDblClick}
    oncontextmenu={onContextMenu}
  ></canvas>

  {#if tip}
    <div class="tip" style="left:{tip.x}px;top:{tip.y}px">
      <div class="tip-name">{tip.rect.name}</div>
      <div class="tip-row">
        {fmtBytes(tip.rect.size)}{tip.rect.parentSize > 0 ? ` · 占父目录 ${fmtPct(tip.rect.size, tip.rect.parentSize)}` : ""}
      </div>
      <div class="tip-row muted">{tip.path}</div>
    </div>
  {/if}

  {#if menu}
    <div class="ctxmenu" style="left:{menu.x}px;top:{menu.y}px">
      {#if menu.rect.isDir}
        <button onclick={() => { onDrill(menu!.rect); menu = null; }}>进入</button>
      {/if}
      <button onclick={() => reveal(menu!.rect.id)}>在资源管理器中显示</button>
      <button onclick={() => copyPath(menu!.path)}>复制路径</button>
    </div>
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
  .ctxmenu {
    position: absolute;
    z-index: 20;
    display: flex;
    flex-direction: column;
    min-width: 180px;
    padding: 4px;
    background: #1a1f29;
    border: 1px solid var(--border);
    border-radius: 8px;
    box-shadow: 0 10px 30px rgba(0, 0, 0, 0.5);
  }
  .ctxmenu button {
    background: transparent;
    border: none;
    border-radius: 5px;
    padding: 6px 10px;
    text-align: left;
  }
  .ctxmenu button:hover {
    background: #263043;
    color: #fff;
  }
</style>
