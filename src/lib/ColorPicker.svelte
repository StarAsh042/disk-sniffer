<script lang="ts">
  import { hexToHsv, hsvToHex } from "./color";

  /** 方形选色器：方形区域选饱和度/明度，下方色相条选色相；每次变化回调 #rrggbb。 */
  let { value, onchange }: { value: string; onchange: (hex: string) => void } = $props();

  let hue = $state(0);
  let sat = $state(0);
  let val = $state(0);
  let area = $state<HTMLDivElement>();
  let bar = $state<HTMLDivElement>();
  // 拖动标记不参与响应式：拖动过程中不把外部值回写到游标，避免抖动
  let dragging = false;

  $effect(() => {
    const v = value;
    if (dragging) return;
    const hsv = hexToHsv(v);
    hue = hsv.h;
    sat = hsv.s;
    val = hsv.v;
  });

  const clamp01 = (x: number): number => Math.min(1, Math.max(0, x));

  function apply(clientX: number, clientY: number, el: HTMLElement): void {
    const b = el.getBoundingClientRect();
    const fx = b.width > 0 ? clamp01((clientX - b.left) / b.width) : 0;
    const fy = b.height > 0 ? clamp01((clientY - b.top) / b.height) : 0;
    if (el === area) {
      sat = fx;
      val = 1 - fy;
    } else {
      hue = fx * 360;
    }
    onchange(hsvToHex(hue, sat, val));
  }

  function down(ev: PointerEvent, el: HTMLDivElement | undefined): void {
    if (!el) return;
    dragging = true;
    try {
      el.setPointerCapture(ev.pointerId);
    } catch {
      /* 合成事件没有活动指针时无法捕获，忽略 */
    }
    apply(ev.clientX, ev.clientY, el);
  }

  function move(ev: PointerEvent, el: HTMLDivElement | undefined): void {
    if (dragging && el) apply(ev.clientX, ev.clientY, el);
  }

  function up(): void {
    dragging = false;
  }

  // 键盘微调：方向键步进 2%，按住 Shift 步进 10%
  function onKey(ev: KeyboardEvent, target: "area" | "bar"): void {
    const step = ev.shiftKey ? 0.1 : 0.02;
    let handled = true;
    if (target === "area") {
      if (ev.key === "ArrowLeft") sat = clamp01(sat - step);
      else if (ev.key === "ArrowRight") sat = clamp01(sat + step);
      else if (ev.key === "ArrowUp") val = clamp01(val + step);
      else if (ev.key === "ArrowDown") val = clamp01(val - step);
      else handled = false;
    } else {
      if (ev.key === "ArrowLeft") hue = (hue - step * 300 + 360) % 360;
      else if (ev.key === "ArrowRight") hue = (hue + step * 300) % 360;
      else handled = false;
    }
    if (!handled) return;
    ev.preventDefault();
    onchange(hsvToHex(hue, sat, val));
  }
</script>

<div class="cp" role="group" aria-label="方形选色器">
  <div
    class="cp-area"
    bind:this={area}
    role="slider"
    tabindex="0"
    aria-label="饱和度与明度"
    aria-valuemin="0"
    aria-valuemax="100"
    aria-valuenow={Math.round(sat * 100)}
    style="background: linear-gradient(to top, #000, transparent), linear-gradient(to right, #fff, hsl({hue} 100% 50%))"
    onpointerdown={(e) => down(e, area)}
    onpointermove={(e) => move(e, area)}
    onpointerup={up}
    onpointercancel={up}
    onkeydown={(e) => onKey(e, "area")}
  >
    <div class="cp-cursor" style="left: {sat * 100}%; top: {(1 - val) * 100}%"></div>
  </div>
  <div
    class="cp-hue"
    bind:this={bar}
    role="slider"
    tabindex="0"
    aria-label="色相"
    aria-valuemin="0"
    aria-valuemax="360"
    aria-valuenow={Math.round(hue)}
    onpointerdown={(e) => down(e, bar)}
    onpointermove={(e) => move(e, bar)}
    onpointerup={up}
    onpointercancel={up}
    onkeydown={(e) => onKey(e, "bar")}
  >
    <div class="cp-thumb" style="left: {(hue / 360) * 100}%"></div>
  </div>
  <div class="cp-row">
    <span class="cp-swatch" style="background: {value}"></span>
    <span class="cp-hex">{value}</span>
  </div>
</div>

<style>
  .cp {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px;
    margin: 2px 0 8px;
    background: #0c0f14;
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  .cp-area {
    position: relative;
    height: 140px;
    border-radius: 6px;
    cursor: crosshair;
    touch-action: none;
  }
  .cp-area:focus-visible,
  .cp-hue:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .cp-cursor {
    position: absolute;
    width: 12px;
    height: 12px;
    margin: -6px 0 0 -6px;
    border: 2px solid #fff;
    border-radius: 50%;
    box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.6);
    pointer-events: none;
  }
  .cp-hue {
    position: relative;
    height: 14px;
    border-radius: 7px;
    background: linear-gradient(to right, #f00, #ff0, #0f0, #0ff, #00f, #f0f, #f00);
    cursor: pointer;
    touch-action: none;
  }
  .cp-thumb {
    position: absolute;
    top: -2px;
    width: 6px;
    height: 18px;
    margin-left: -3px;
    border: 2px solid #fff;
    border-radius: 3px;
    box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.6);
    pointer-events: none;
  }
  .cp-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 12px;
    color: var(--muted);
  }
  .cp-swatch {
    width: 18px;
    height: 18px;
    border-radius: 4px;
    border: 1px solid var(--border);
  }
</style>
