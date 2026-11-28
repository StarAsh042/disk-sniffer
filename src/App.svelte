<script lang="ts">
  import { onMount } from "svelte";
  import Treemap from "./lib/Treemap.svelte";
  import {
    cancelScan,
    createWindow,
    isTauri,
    listDrives,
    nodePath,
    onScanEvent,
    revealNode,
    setFrameInterval,
    setShowFlags,
    startScan,
    togglePause,
  } from "./lib/api";
  import { fmtBytes } from "./lib/format";
  import type { DriveInfo, RectNode, ScanFrame, ScanProgress, ScanSummary } from "./lib/types";

  let drives = $state<DriveInfo[]>([]);
  let path = $state("C:\\");
  let scanning = $state(false);
  let paused = $state(false);
  let showFree = $state(false);
  let showUnacc = $state(false);
  let filterText = $state("");
  let settingsOpen = $state(false);
  let previewEnabled = $state(true);
  let frameInterval = $state(200);
  const APP_VERSION = "0.3.0";
  let progress = $state<ScanProgress | null>(null);
  let preview = $state<ScanFrame | null>(null);
  let summary = $state<ScanSummary | null>(null);
  let errorMsg = $state("");
  let navStack = $state<{ id: number; name: string }[]>([]);
  let fwdStack = $state<{ id: number; name: string }[]>([]);
  let depth = $state(4);
  let scanGen = $state(0);

  const currentRootId = $derived(navStack.length ? navStack[navStack.length - 1].id : -1);
  const canAct = $derived(currentRootId >= 0 && !scanning);
  const canGoBack = $derived(navStack.length > 1 && !scanning);

  function goHome(): void {
    if (navStack.length > 1 && !scanning) {
      fwdStack = [...fwdStack, ...navStack.slice(1).reverse()];
      navStack = navStack.slice(0, 1);
    }
  }

  function goForward(): void {
    if (fwdStack.length > 0 && !scanning) {
      navStack = [...navStack, fwdStack[fwdStack.length - 1]];
      fwdStack = fwdStack.slice(0, -1);
    }
  }

  async function rescanCurrent(): Promise<void> {
    if (currentRootId < 0 || scanning) return;
    try {
      path = await nodePath(currentRootId);
      await scan();
    } catch (e) {
      console.error(e);
    }
  }

  function onKeydown(ev: KeyboardEvent): void {
    const el = document.activeElement;
    const tag = el?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;
    if (ev.key === "Backspace") {
      ev.preventDefault();
      goUp();
    } else if (ev.key === "F5") {
      ev.preventDefault();
      void rescanCurrent();
    } else if (ev.key === "f" || ev.key === "F") {
      if (ev.ctrlKey) {
        ev.preventDefault();
        document.getElementById("filter-input")?.focus();
      }
    }
  }

  function depthDown(): void {
    depth = Math.max(1, depth - 1);
  }

  function depthUp(): void {
    depth = Math.min(8, depth + 1);
  }

  async function revealCurrent(): Promise<void> {
    if (currentRootId < 0) return;
    try {
      await revealNode(currentRootId);
    } catch (e) {
      console.error(e);
    }
  }

  async function copyCurrent(): Promise<void> {
    if (currentRootId < 0) return;
    try {
      const p = await nodePath(currentRootId);
      await navigator.clipboard.writeText(p);
    } catch (e) {
      console.error(e);
    }
  }

  onMount(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;

    onScanEvent((e) => {
      if (e.type === "frame") {
        scanning = true;
        if (previewEnabled) preview = e.data;
      } else if (e.type === "progress") {
        scanning = true;
        progress = e.data;
      } else if (e.type === "complete") {
        scanning = false;
        paused = false;
        progress = null;
        preview = null;
        summary = e.data;
        if (e.data.cancelled) {
          errorMsg = "扫描已取消";
        } else {
          errorMsg = "";
          scanGen++;
          navStack = [{ id: e.data.rootId, name: labelOf(e.data.rootPath) }];
        }
      } else {
        scanning = false;
        paused = false;
        progress = null;
        preview = null;
        errorMsg = e.data;
      }
    }).then((u) => {
      if (disposed) u();
      else unlisten = u;
    });

    listDrives()
      .then((d) => {
        drives = d;
      })
      .catch(() => {});

    // 恢复本地设置
    try {
      previewEnabled = localStorage.getItem("dsniffer.preview") !== "0";
      const fi = Number(localStorage.getItem("dsniffer.frameInterval") ?? "200");
      frameInterval = [100, 200, 500].includes(fi) ? fi : 200;
      if (isTauri && frameInterval !== 200) void setFrameInterval(frameInterval);
    } catch {
      /* localStorage 不可用时使用默认值 */
    }

    return () => {
      disposed = true;
      unlisten?.();
    };
  });

  function labelOf(p: string): string {
    const norm = p.replace(/[\\/]+$/, "");
    const idx = Math.max(norm.lastIndexOf("\\"), norm.lastIndexOf("/"));
    return idx >= 0 ? norm.slice(idx + 1) : norm || p;
  }

  async function scan(): Promise<void> {
    errorMsg = "";
    summary = null;
    navStack = [];
    fwdStack = [];
    progress = null;
    preview = null;
    paused = false;
    filterText = "";
    try {
      await startScan(path);
    } catch (e) {
      errorMsg = String(e);
    }
  }

  async function onTogglePause(): Promise<void> {
    try {
      paused = await togglePause();
    } catch (e) {
      console.error(e);
    }
  }

  async function toggleFree(): Promise<void> {
    showFree = !showFree;
    await applyShowFlags();
  }

  async function toggleUnacc(): Promise<void> {
    showUnacc = !showUnacc;
    await applyShowFlags();
  }

  async function applyShowFlags(): Promise<void> {
    try {
      await setShowFlags(showFree, showUnacc);
    } catch (e) {
      console.error(e);
    }
  }

  async function openNewWindow(): Promise<void> {
    try {
      await createWindow();
    } catch (e) {
      console.error(e);
    }
  }

  async function saveSettings(): Promise<void> {
    try {
      localStorage.setItem("dsniffer.preview", previewEnabled ? "1" : "0");
      localStorage.setItem("dsniffer.frameInterval", String(frameInterval));
      if (isTauri) await setFrameInterval(frameInterval);
    } catch (e) {
      console.error(e);
    }
    settingsOpen = false;
  }

  function resetSettings(): void {
    previewEnabled = true;
    frameInterval = 200;
  }

  async function stop(): Promise<void> {
    try {
      await cancelScan();
    } catch {
      /* 忽略 */
    }
  }

  function drill(r: RectNode): void {
    fwdStack = [];
    navStack = [...navStack, { id: r.id, name: r.name }];
  }

  function goUp(): void {
    if (navStack.length > 1 && !scanning) {
      fwdStack = [...fwdStack, navStack[navStack.length - 1]];
      navStack = navStack.slice(0, -1);
    }
  }

  function jump(i: number): void {
    if (i < navStack.length - 1 && !scanning) {
      fwdStack = [...fwdStack, ...navStack.slice(i + 1).reverse()];
      navStack = navStack.slice(0, i + 1);
    }
  }
</script>

<svelte:window onkeydown={onKeydown} />

<div class="app">

  <header class="bar">
    <span class="brand">🔍</span>
    <button onclick={goUp} disabled={!canGoBack} title="后退 (Backspace)">←</button>
    <button onclick={goForward} disabled={fwdStack.length === 0 || scanning} title="前进">→</button>
    <button onclick={goUp} disabled={!canGoBack} title="返回上一级（右键画布同效）">
      ⬆ 上一级
    </button>
    <button onclick={goHome} disabled={navStack.length <= 1} title="回到扫描根">🏠 根目录</button>
    <input
      class="path"
      bind:value={path}
      placeholder="输入要分析的磁盘或目录，如 C:\\"
      spellcheck="false"
      onkeydown={(e) => e.key === "Enter" && scan()}
    />
    <button class="primary" onclick={scanning ? stop : scan}>
      {scanning ? "⏹ 取消" : "🔄 扫描"}
    </button>
  </header>

  <div class="bar">
    <input
      id="filter-input"
      class="filter"
      bind:value={filterText}
      placeholder="过滤：*.jpg、>100MB（逗号分隔）"
      spellcheck="false"
    />
    <button onclick={revealCurrent} disabled={!canAct} title="在资源管理器中打开当前目录">
      📂 打开位置
    </button>
    <button onclick={copyCurrent} disabled={!canAct} title="复制当前目录完整路径">📋 复制路径</button>
    <button onclick={onTogglePause} disabled={!scanning} title="暂停/继续扫描">
      {paused ? "▶ 继续" : "⏸ 暂停"}
    </button>
    <button onclick={openNewWindow} title="打开新窗口（独立扫描）">🪟 新建窗口</button>
    <button
      class="toggle"
      class:on={showFree}
      onclick={toggleFree}
      disabled={!canAct}
      title="显示磁盘可用空间（扫描时快照，不计入目录总量）"
    >
      可用空间
    </button>
    <button
      class="toggle"
      class:on={showUnacc}
      onclick={toggleUnacc}
      disabled={!canAct}
      title="显示不可访问区域（大小未知）"
    >
      不可访问空间
    </button>
    <span class="depth-ctl" title="嵌套层级（1–8）">
      <button onclick={depthDown} disabled={depth <= 1}>−</button>
      <span class="depth-val">{depth}</span>
      <button onclick={depthUp} disabled={depth >= 8}>+</button>
    </span>
    <button onclick={() => (settingsOpen = true)} title="设置">⚙ 设置</button>
  </div>

  <nav class="crumbs">
    {#if navStack.length === 0}
      {#if scanning}
        <span class="muted">正在扫描 {path} …</span>
      {:else}
        <span class="muted">未加载任何扫描结果</span>
      {/if}
    {:else}
      {#each navStack as crumb, i (crumb.id)}
        {#if i > 0}<span class="sep">›</span>{/if}
        {#if i === navStack.length - 1}
          <span class="crumb current">{crumb.name}</span>
        {:else}
          <button class="crumb" onclick={() => jump(i)}>{crumb.name}</button>
        {/if}
      {/each}
    {/if}
  </nav>

  {#if scanning}
    <div class="scanbar">
      <div class="indeterminate"></div>
      <span class="scaninfo">
        {#if paused}
          ⏸ 已暂停 · 点击「▶ 继续」恢复扫描
        {:else if progress}
          已扫描 {progress.files.toLocaleString()} 文件 / {progress.dirs.toLocaleString()} 目录 · {fmtBytes(progress.bytes)}
          <span class="cur">{progress.current}</span>
        {:else}
          准备扫描…
        {/if}
      </span>
    </div>
  {/if}

  {#if errorMsg && !scanning}
    <div class="error">{errorMsg}</div>
  {/if}

  <main>
    {#if currentRootId >= 0 || scanning}
      <Treemap
        rootId={currentRootId}
        depth={depth}
        scanGen={scanGen}
        scanning={scanning}
        preview={preview}
        showFree={showFree}
        showUnacc={showUnacc}
        filterText={filterText}
        onDrill={drill}
        onUp={goUp}
      />
    {:else}
      <div class="welcome">
        <h1>🔍 Disk Sniffer</h1>
        <p class="muted">输入路径或选择磁盘，点击「扫描」开始分析空间占用。</p>
        <div class="drives">
          {#each drives as d (d.mount)}
            <button onclick={() => { path = d.mount; scan(); }}>
              <b>{d.mount}</b>
              <span>共 {fmtBytes(d.total)} · 可用 {fmtBytes(d.free)}</span>
            </button>
          {/each}
        </div>
        {#if !isTauri}
          <p class="hint muted">当前为浏览器 Mock 模式，数据为随机生成的演示数据。</p>
        {/if}
      </div>
    {/if}
  </main>

  <footer>
    {#if summary && !scanning && !summary.cancelled}
      <span>总大小 <b>{fmtBytes(summary.totalSize)}</b></span>
      <span>{summary.files.toLocaleString()} 文件 · {summary.dirs.toLocaleString()} 目录</span>
      {#if summary.errors + summary.skipped > 0}
        <span class="muted">{summary.errors + summary.skipped} 项跳过/出错</span>
      {/if}
      <span class="muted">耗时 {(summary.durationMs / 1000).toFixed(1)}s</span>
    {:else}
      <span class="muted">左键单击进入下一级 · 右键单击返回上一级 · 过滤支持 *.jpg 与 >100MB</span>
    {/if}
  </footer>

  {#if settingsOpen}
    <div
      class="modal-overlay"
      role="button"
      tabindex="-1"
      onclick={() => (settingsOpen = false)}
      onkeydown={(e) => e.key === "Enter" && (settingsOpen = false)}
    >
      <div
        class="modal"
        role="dialog"
        aria-modal="true"
        aria-label="设置"
        tabindex="-1"
        onclick={(e) => e.stopPropagation()}
        onkeydown={(e) => e.stopPropagation()}
      >
        <h2>设置</h2>
        <label class="set-row">
          <input type="checkbox" bind:checked={previewEnabled} />
          <span>实时预览（扫描进行时显示分块，关闭后等完成再显示）</span>
        </label>
        <div class="set-row">
          <span>帧间隔</span>
          <select bind:value={frameInterval}>
            <option value={100}>100ms（更快）</option>
            <option value={200}>200ms（默认）</option>
            <option value={500}>500ms（更省）</option>
          </select>
        </div>
        <div class="set-actions">
          <button onclick={resetSettings}>恢复默认</button>
          <span class="flex-spacer"></span>
          <button class="primary" onclick={saveSettings}>保存</button>
          <button onclick={() => (settingsOpen = false)}>关闭</button>
        </div>
        <p class="muted about">Disk Sniffer v{APP_VERSION} · 设置保存在浏览器本地存储</p>
      </div>
    </div>
  {/if}
</div>
