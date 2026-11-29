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

  function scheduleLayout(): void {
    cancelAnimationFrame(raf);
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
    if (!scanning) scheduleLayout();
  });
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
  // 数据或悬停变化 → 重绘
  $effect(() => {
    void rects;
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
    const a = appearance;
    const pat = a.fill === "dots" || a.fill === "stripe" ? patternFor(ctx, a.fill) : null;
    for (const r of displayRects) {
      const hot = hover !== null && hover.id === r.id;
      const px = r.x + a.pad;
      const py = r.y + a.pad;
      const pw = Math.max(0, r.w - 2 * a.pad);
      const ph = Math.max(0, r.h - 2 * a.pad);
      ctx.fillStyle = fillColor(r, hot);
      if (a.radius > 0 && pw > a.radius && ph > a.radius) {
        ctx.beginPath();
        ctx.roundRect(px, py, pw, ph, a.radius);
        ctx.fill();
      } else {
        ctx.fillRect(px, py, pw, ph);
      }
      if (pat && pw > 4 && ph > 4) {
        ctx.save();
        ctx.fillStyle = pat;
        if (a.radius > 0 && pw > a.radius && ph > a.radius) {
          ctx.beginPath();
          ctx.roundRect(px, py, pw, ph, a.radius);
          ctx.fill();
        } else {
          ctx.fillRect(px, py, pw, ph);
        }
        ctx.restore();
      }
      ctx.strokeStyle = hot ? "#ffb648" : "rgba(6,8,12,0.65)";
      ctx.lineWidth = hot ? 2 : a.stroke;
      if (a.stroke > 0 || hot) {
        if (a.radius > 0 && pw > a.radius && ph > a.radius) {
          ctx.beginPath();
          ctx.roundRect(px + 0.5, py + 0.5, Math.max(0, pw - 1), Math.max(0, ph - 1), a.radius);
          ctx.stroke();
        } else {
          ctx.strokeRect(px + 0.5, py + 0.5, Math.max(0, pw - 1), Math.max(0, ph - 1));
        }
      }
      drawLabel(ctx, r, hot, px, py, pw);
    }
  }

  function drawLabel(
    ctx: CanvasRenderingContext2D,
    r: RectNode,
    hot: boolean,
    px: number,
    py: number,
    pw: number,
  ): void {
    if (pw < 46 || r.h < 14) return;
    ctx.save();
    ctx.beginPath();
    ctx.rect(px + 1, py + 1, pw - 2, r.h - 2);
    ctx.clip();
    ctx.font = `${appearance.fontSize}px 'Segoe UI', system-ui, sans-serif`;
    ctx.fillStyle = hot ? "#ffe9c4" : "rgba(235,240,250,0.92)";
    const max = pw - 8;
    if (ctx.measureText(r.name).width > max) {
      let t = r.name;
      while (t.length > 1 && ctx.measureText(`${t}…`).width > max) t = t.slice(0, -1);
      ctx.fillText(`${t}…`, px + 4, py + 2);
    } else {
      ctx.fillText(r.name, px + 4, py + 2);
    }
    if (r.h >= 28) {
      ctx.fillStyle = "rgba(215,224,238,0.6)";
      const sizeText =
        r.kind === "unaccessible" ? "大小未知" : `${r.provisional ? "≥ " : ""}${fmtBytes(r.size)}`;
      ctx.fillText(sizeText, px + 4, py + appearance.fontSize + 4);
    }
    ctx.restore();
  }

  // ---------- 交互 ----------

  function rectAt(px: number, py: number): RectNode | null {
    // 数组先父后子，取最后一个命中的即是最上层（最深层）矩形
    let found: RectNode | null = null;
    for (const r of displayRects) {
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
