<script lang="ts">
  import { onMount } from "svelte";
  import Treemap from "./lib/Treemap.svelte";
  import {
    cancelScan,
    checkUpdate,
    downloadUpdate,
    installMcpDsh,
    installUpdate,
    isTauri,
    largestFiles,
    listDrives,
    mcpSetup,
    mcpSkillContent,
    mcpStatus,
    nodeAncestors,
    nodePath,
    onScanEvent,
    pickDirectory,
    revealNode,
    setFrameInterval,
    setPreviewRoot,
    setShowFlags,
    setViewport,
    startScan,
    togglePause,
  } from "./lib/api";
  import { fmtBytes, fmtDuration } from "./lib/format";
  import ColorPicker from "./lib/ColorPicker.svelte";
  import {
    defaultAppearance,
    loadAppearance,
    saveAppearance,
    splitExtensions,
    type Appearance,
  } from "./lib/appearance";
  import type {
    DriveInfo,
    FileEntry,
    McpSetup,
    McpStatusView,
    RectNode,
    ScanFrame,
    ScanProgress,
    ScanSummary,
    SessionState,
    UpdateInfo,
  } from "./lib/types";

  // 由构建时从 package.json 注入，避免多处版本号不同步
  const APP_VERSION = __APP_VERSION__;

  const PRESETS: { id: Appearance["method"]; name: string }[] = [
    { id: "sniffer", name: "单色渐变" },
    { id: "multicolor", name: "按深度多彩" },
    { id: "custom", name: "自定义基色" },
  ];

  let drives = $state<DriveInfo[]>([]);
  let sessions = $state<SessionState[]>([newSession()]);
  // 有意捕获初始会话 id（首个标签）
  // svelte-ignore state_referenced_locally
  let activeId = $state(sessions[0].id);
  let settingsOpen = $state(false);
  let pendingClose = $state<SessionState | null>(null);
  let previewEnabled = $state(true);
  let frameInterval = $state(500);
  let appearance = $state<Appearance>(loadAppearance());
  // 扫描排除规则（全局）：名称匹配任意层级，或按路径前缀；每行/逗号分隔
  const DEFAULT_EXCLUDES = "node_modules\ntarget\n.git\n$Recycle.Bin\nSystem Volume Information";
  function loadExcludes(): string {
    try {
      return localStorage.getItem("dsniffer.excludes") ?? DEFAULT_EXCLUDES;
    } catch {
      return DEFAULT_EXCLUDES;
    }
  }
  let excludesText = $state(loadExcludes());
  function parseExcludes(): string[] {
    return excludesText
      .split(/[\n,;]+/)
      .map((s) => s.trim())
      .filter(Boolean);
  }
  // 扫描引擎：自动（卷根优先 MFT）/ MFT 直读 / 标准遍历
  const ENGINES = [
    { id: "auto", name: "自动（卷根优先 MFT）" },
    { id: "mft", name: "NTFS MFT 直读" },
    { id: "walk", name: "标准遍历" },
  ];
  function loadEngine(): string {
    try {
      return localStorage.getItem("dsniffer.engine") ?? "auto";
    } catch {
      return "auto";
    }
  }
  let engine = $state(loadEngine());
  // 内容区（实时预览的视口）：开始扫描前把它的尺寸同步给后端
  let mainEl = $state<HTMLElement>();
  // 设置对话框里正在展开方形选色器的文件类型行（-1 表示没有）
  let picking = $state(-1);
  // MCP 接入：程序路径/指令、连接指示灯、指南展开状态
  let mcp = $state<McpSetup | null>(null);
  let mcpView = $state<McpStatusView | null>(null);
  let mcpGuideOpen = $state(false);
  let mcpMsg = $state("");
  let settingsMsg = $state("");
  // 软件更新
  function loadUpdateProxy(): boolean {
    try {
      return localStorage.getItem("dsniffer.updateProxy") === "1";
    } catch {
      return false;
    }
  }
  let updateProxy = $state(loadUpdateProxy());
  let updateChecking = $state(false);
  let updateBusy = $state(false);
  let updateInfo = $state<UpdateInfo | null>(null);
  let updateMsg = $state("");
  let mcpInstalling = $state(false);
  const mcpStatusText = $derived(
    mcpView?.alive
      ? `已连接 · ${mcpView.clientName ?? "MCP 客户端"}${mcpView.clientVersion ? ` ${mcpView.clientVersion}` : ""}`
      : mcpView
        ? `未连接（上次心跳 ${Math.max(1, Math.round(mcpView.lastSeenMsAgo / 1000))} 秒前）`
        : "未连接",
  );
  const mcpJson = $derived(
    JSON.stringify(
      { mcpServers: { "disk-sniffer": { command: mcp?.serverPath ?? "disk-sniffer-mcp.exe", args: [] } } },
      null,
      2,
    ),
  );

  const active = $derived(sessions.find((s) => s.id === activeId) ?? sessions[0]);
  const currentRootId = $derived(
    active.navStack.length ? active.navStack[active.navStack.length - 1].id : -1,
  );
  const canAct = $derived(currentRootId >= 0 && !active.scanning);
  const canGoBack = $derived(active.navStack.length > 1);

  function newSession(): SessionState {
    return {
      id: `s-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`,
      label: "新标签",
      path: "",
      scanRootId: null,
      navStack: [],
      fwdStack: [],
      scanning: false,
      paused: false,
      progress: null,
      preview: null,
      summary: null,
      errorMsg: "",
      filterText: "",
      depth: 2,
      showFree: false,
      showUnacc: false,
      scanGen: 0,
      scanStartedAt: 0,
      etaSeconds: null,
      etaText: "估算中…",
      rootIsVolume: false,
      topOpen: false,
      topFiles: [],
    };
  }

  function newTab(): void {
    const s = newSession();
    sessions = [...sessions, s];
    activeId = s.id;
  }

  function requestCloseTab(id: string): void {
    const s = sessions.find((x) => x.id === id);
    if (!s) return;
    pendingClose = s;
  }

  async function doCloseTab(): Promise<void> {
    const s = pendingClose;
    if (!s) {
      pendingClose = null;
      return;
    }
    if (s.scanning) {
      try {
        await cancelScan(s.id); // 后端等待扫描线程退出
      } catch {
        /* 忽略 */
      }
    }
    const idx = sessions.findIndex((x) => x.id === s.id);
    const rest = sessions.filter((x) => x.id !== s.id);
    pendingClose = null;
    if (rest.length === 0) {
      const fresh = newSession();
      sessions = [fresh];
      activeId = fresh.id;
      return;
    }
    sessions = rest;
    if (activeId === s.id) activeId = rest[Math.min(idx, rest.length - 1)].id;
  }

  function labelOf(p: string): string {
    const norm = p.replace(/[\\/]+$/, "");
    const idx = Math.max(norm.lastIndexOf("\\"), norm.lastIndexOf("/"));
    return idx >= 0 ? norm.slice(idx + 1) : norm || p;
  }

  // ---------- 会话级操作（全部作用于激活标签） ----------

  async function scan(s: SessionState, target: string): Promise<void> {
    s.errorMsg = "";
    s.summary = null;
    s.scanRootId = null;
    s.navStack = [];
    s.fwdStack = [];
    s.progress = null;
    s.preview = null;
    s.paused = false;
    s.filterText = "";
    s.path = target;
    s.label = labelOf(target);
    s.scanStartedAt = Date.now();
    s.etaSeconds = null;
    s.etaText = "估算中…";
    s.rootIsVolume = /^[a-zA-Z]:\\?$/i.test(target);
    try {
      // 先同步内容区尺寸再开始扫描：扫描一开始就会按视口布局并立即发出首帧
      //（实时预览组件此时还没挂载，来不及自己同步）
      if (mainEl && mainEl.clientWidth >= 20) {
        await setViewport(s.id, mainEl.clientWidth, mainEl.clientHeight);
      }
      await startScan(s.id, target, parseExcludes(), engine);
    } catch (e) {
      s.errorMsg = String(e);
    }
  }

  /** ETA：已扫字节 / 卷已用空间 → 剩余秒数，指数平滑 */
  function updateEta(s: SessionState): void {
    const used = s.progress?.usedBytes ?? 0;
    const scanned = s.progress?.bytes ?? 0;
    const elapsed = (Date.now() - s.scanStartedAt) / 1000;
    const f = used > 0 ? Math.min(1, scanned / used) : 0;
    if (f < 0.02 || elapsed < 1) {
      s.etaText = "估算中…";
      return;
    }
    const raw = (elapsed * (1 - f)) / f;
    s.etaSeconds = s.etaSeconds == null ? raw : s.etaSeconds * 0.6 + raw * 0.4;
    s.etaText = fmtDuration(s.etaSeconds);
  }

  function stop(): void {
    if (active.scanning) void cancelScan(active.id).catch(() => {});
  }

  function goHome(): void {
    if (active.navStack.length > 1) {
      active.fwdStack = [...active.fwdStack, ...active.navStack.slice(1).reverse()];
      active.navStack = active.navStack.slice(0, 1);
      if (active.scanning) void setPreviewRoot(active.id, currentRootId);
    }
  }

  function goForward(): void {
    if (active.fwdStack.length > 0) {
      active.navStack = [...active.navStack, active.fwdStack[active.fwdStack.length - 1]];
      active.fwdStack = active.fwdStack.slice(0, -1);
      if (active.scanning) void setPreviewRoot(active.id, currentRootId);
    }
  }

  async function rescanCurrent(): Promise<void> {
    if (currentRootId < 0 || active.scanning) return;
    try {
      const p = await nodePath(active.id, currentRootId);
      await scan(active, p);
    } catch (e) {
      console.error(e);
    }
  }

  function drill(r: RectNode): void {
    active.fwdStack = [];
    active.navStack = [...active.navStack, { id: r.id, name: r.name }];
    if (active.scanning) void setPreviewRoot(active.id, r.id);
  }

  function goUp(): void {
    if (active.navStack.length > 1) {
      active.fwdStack = [...active.fwdStack, active.navStack[active.navStack.length - 1]];
      active.navStack = active.navStack.slice(0, -1);
      if (active.scanning) void setPreviewRoot(active.id, currentRootId);
    }
  }

  function jump(i: number): void {
    if (i < active.navStack.length - 1) {
      active.fwdStack = [...active.fwdStack, ...active.navStack.slice(i + 1).reverse()];
      active.navStack = active.navStack.slice(0, i + 1);
      if (active.scanning) void setPreviewRoot(active.id, currentRootId);
    }
  }

  // ---------- 最大文件面板 ----------

  async function refreshTopFilesFor(s: SessionState): Promise<void> {
    if (!s.topOpen) return;
    try {
      s.topFiles = await largestFiles(s.id, 100);
    } catch (e) {
      console.error(e);
      s.topFiles = [];
    }
  }

  async function toggleTop(): Promise<void> {
    active.topOpen = !active.topOpen;
    if (active.topOpen) await refreshTopFilesFor(active);
  }

  /** 从面板定位文件：进入它所在的目录，画布里即可看到该方块 */
  async function locateFile(f: FileEntry): Promise<void> {
    try {
      const chain = await nodeAncestors(active.id, f.id);
      const parents = chain.slice(0, -1);
      if (parents.length === 0) return;
      active.fwdStack = [];
      active.navStack = parents;
      if (active.scanning) void setPreviewRoot(active.id, parents[parents.length - 1].id);
    } catch (e) {
      console.error(e);
    }
  }

  function depthDown(): void {
    active.depth = Math.max(1, active.depth - 1);
  }

  function depthUp(): void {
    active.depth = Math.min(8, active.depth + 1);
  }

  async function onTogglePause(): Promise<void> {
    try {
      active.paused = await togglePause(active.id);
    } catch (e) {
      console.error(e);
    }
  }

  function toggleFree(): void {
    active.showFree = !active.showFree;
    void setShowFlags(active.id, active.showFree, active.showUnacc).catch(console.error);
  }

  function toggleUnacc(): void {
    active.showUnacc = !active.showUnacc;
    void setShowFlags(active.id, active.showFree, active.showUnacc).catch(console.error);
  }

  async function revealCurrent(): Promise<void> {
    if (currentRootId < 0) return;
    try {
      await revealNode(active.id, currentRootId);
    } catch (e) {
      console.error(e);
    }
  }

  async function copyCurrent(): Promise<void> {
    if (currentRootId < 0) return;
    try {
      const p = await nodePath(active.id, currentRootId);
      await navigator.clipboard.writeText(p);
    } catch (e) {
      console.error(e);
    }
  }

  async function customScan(): Promise<void> {
    const dir = await pickDirectory();
    if (dir) await scan(active, dir);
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
    } else if ((ev.key === "f" || ev.key === "F") && ev.ctrlKey) {
      ev.preventDefault();
      document.getElementById("filter-input")?.focus();
    }
  }

  onMount(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;

    onScanEvent((e) => {
      const s = sessions.find((x) => x.id === e.data.sessionId);
      if (!s) return;
      if (e.type === "frame") {
        s.scanning = true;
        // 首帧播种扫描根条目：此后右键返回/回根/面包屑语义与完成后一致
        if (s.scanRootId == null) {
          s.scanRootId = e.data.rootId;
          if (s.navStack.length === 0) s.navStack = [{ id: e.data.rootId, name: s.label }];
        }
        // 帧按当前视图根过滤（导航后旧根的帧忽略，直到预览根跟上）
        const viewRoot = s.navStack.length ? s.navStack[s.navStack.length - 1].id : null;
        if (previewEnabled && (viewRoot === null || e.data.rootId === viewRoot)) {
          s.preview = e.data;
        }
      } else if (e.type === "progress") {
        s.scanning = true;
        s.progress = e.data;
        updateEta(s);
      } else if (e.type === "complete") {
        s.scanning = false;
        s.paused = false;
        s.progress = null;
        s.preview = null;
        s.summary = e.data;
        if (e.data.cancelled) {
          // 取消：回到起始页（清空视图栈）
          s.navStack = [];
          s.fwdStack = [];
          s.errorMsg = "扫描已取消";
        } else {
          s.errorMsg = "";
          s.scanGen++;
          s.scanRootId = e.data.rootId;
          s.label = labelOf(e.data.rootPath);
          s.navStack = [{ id: e.data.rootId, name: s.label }];
          void refreshTopFilesFor(s);
        }
      } else {
        s.scanning = false;
        s.paused = false;
        s.progress = null;
        s.preview = null;
        s.errorMsg = e.data.message;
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
      const fi = Number(localStorage.getItem("dsniffer.frameInterval") ?? "500");
      frameInterval = [100, 200, 500].includes(fi) ? fi : 500;
      if (isTauri) void setFrameInterval(activeId, frameInterval);
    } catch {
      /* localStorage 不可用时使用默认值 */
    }

    return () => {
      disposed = true;
      unlisten?.();
    };
  });

  async function saveSettings(): Promise<void> {
    try {
      localStorage.setItem("dsniffer.preview", previewEnabled ? "1" : "0");
      localStorage.setItem("dsniffer.frameInterval", String(frameInterval));
      localStorage.setItem("dsniffer.excludes", excludesText);
      localStorage.setItem("dsniffer.engine", engine);
      localStorage.setItem("dsniffer.updateProxy", updateProxy ? "1" : "0");
      saveAppearance(appearance);
      if (isTauri) await setFrameInterval(activeId, frameInterval);
      settingsMsg = "已保存";
      setTimeout(() => (settingsMsg = ""), 2000);
    } catch (e) {
      console.error(e);
      settingsMsg = `保存失败：${String(e)}`;
    }
  }

  function resetSettings(): void {
    previewEnabled = true;
    frameInterval = 500;
    excludesText = DEFAULT_EXCLUDES;
    updateProxy = false;
    engine = "auto";
    appearance = defaultAppearance();
    picking = -1;
    saveAppearance(appearance);
  }

  // ---------- 文件类型配色 ----------

  function addType(): void {
    appearance.typeColors.push({ name: "新类型", extensions: [], color: "#4da3ff" });
    picking = appearance.typeColors.length - 1;
  }

  function removeType(i: number): void {
    appearance.typeColors.splice(i, 1);
    if (picking === i) picking = -1;
    else if (picking > i) picking -= 1;
  }

  // ---------- MCP 接入 ----------

  async function refreshMcpStatus(): Promise<void> {
    try {
      mcpView = await mcpStatus();
    } catch {
      mcpView = null;
    }
  }

  async function copyText(text: string, okMsg: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(text);
      mcpMsg = okMsg;
      return;
    } catch {
      // 剪贴板 API 不可用（窗口未聚焦 / 旧环境）时退回 execCommand
    }
    try {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      const ok = document.execCommand("copy");
      ta.remove();
      mcpMsg = ok ? okMsg : "复制失败：剪贴板不可用";
    } catch (e) {
      mcpMsg = `复制失败：${String(e)}`;
    }
  }

  async function installToDsh(): Promise<void> {
    if (mcpInstalling) return;
    mcpInstalling = true;
    mcpMsg = "";
    try {
      mcpMsg = await installMcpDsh(mcp?.dshProfile);
      await refreshMcpStatus();
    } catch (e) {
      mcpMsg = String(e);
    } finally {
      mcpInstalling = false;
    }
  }

  /** 复制接入包：MCP 接入指令 + 配套 Skill 原文 */
  async function copyAccessBundle(): Promise<void> {
    try {
      const skill = await mcpSkillContent();
      const text = [
        "# Disk Sniffer MCP 接入（DSH）",
        mcp?.dshCommand ?? "",
        "",
        "# 配套 Skill：保存到 %USERPROFILE%\\.dsh\\skills\\disk-sniffer\\SKILL.md",
        skill,
      ].join("\n");
      await copyText(text, "接入指令与 Skill 已复制");
    } catch (e) {
      mcpMsg = `复制失败：${String(e)}`;
    }
  }

  // ---------- 软件更新 ----------

  async function checkForUpdates(): Promise<void> {
    if (updateChecking || updateBusy) return;
    updateChecking = true;
    updateInfo = null;
    updateMsg = "";
    try {
      updateInfo = await checkUpdate(updateProxy);
      if (!updateInfo) updateMsg = "已是最新版本";
    } catch (e) {
      updateMsg = `检查失败：${String(e)}`;
    } finally {
      updateChecking = false;
    }
  }

  async function downloadAndInstall(): Promise<void> {
    if (!updateInfo || updateBusy) return;
    updateBusy = true;
    try {
      updateMsg = "正在下载安装包…";
      const path = await downloadUpdate(
        updateInfo.url,
        updateInfo.sha256,
        updateInfo.assetName,
        updateProxy,
      );
      updateMsg = "正在安装，应用将退出并重启…";
      await installUpdate(path);
    } catch (e) {
      updateMsg = `更新失败：${String(e)}`;
      updateBusy = false;
    }
  }

  // 设置打开时加载 MCP 接入信息，并每 2 秒刷新连接指示灯
  $effect(() => {
    if (!settingsOpen) return;
    mcpMsg = "";
    void mcpSetup()
      .then((s) => (mcp = s))
      .catch((e) => (mcpMsg = String(e)));
    void refreshMcpStatus();
    const timer = setInterval(() => void refreshMcpStatus(), 2000);
    return () => clearInterval(timer);
  });
</script>

<svelte:window onkeydown={onKeydown} oncontextmenu={(e) => e.preventDefault()} />

<div class="app" class:settings-mode={settingsOpen}>
  <div class="tabbar">
    {#each sessions as s (s.id)}
      <div class="tab" class:active={s.id === activeId && !settingsOpen} class:scanning={s.scanning}>
        <button
          class="tab-btn"
          onclick={() => {
            activeId = s.id;
            settingsOpen = false;
          }}
          title={s.path || "空白标签"}
        >
          {#if s.scanning}<span class="tab-dot">●</span>{/if}
          {s.label}
        </button>
        <button class="tab-close" onclick={() => requestCloseTab(s.id)} title="关闭标签">×</button>
      </div>
    {/each}
    <button class="tab newtab" onclick={newTab} title="新建标签">＋</button>
    <button
      class="tab newtab settings-tab"
      class:active={settingsOpen}
      onclick={() => (settingsOpen = true)}
      title="设置"
    >
      ⚙ 设置
    </button>
  </div>

  <header class="bar">
    <button onclick={goUp} disabled={!canGoBack} title="后退 (Backspace)">←</button>
    <button onclick={goForward} disabled={active.fwdStack.length === 0 || active.scanning} title="前进">→</button>
    <button onclick={goUp} disabled={!canGoBack} title="返回上一级（右键画布同效）">⬆</button>
    <button onclick={goHome} disabled={!canGoBack} title="回到扫描根">🏠</button>
    <button onclick={onTogglePause} disabled={!active.scanning} title="暂停/继续扫描">
      {active.paused ? "▶" : "⏸"}
    </button>
    <button
      class="primary"
      onclick={active.scanning ? stop : rescanCurrent}
      disabled={!active.scanning && !canAct}
      title={active.scanning ? "取消当前扫描" : "重新扫描当前目录 (F5)"}
    >
      {active.scanning ? "⏹ 取消" : "🔄 重新扫描"}
    </button>
    <input
      id="filter-input"
      class="filter"
      value={active.filterText}
      oninput={(e) => (active.filterText = e.currentTarget.value)}
      placeholder="过滤：*.jpg、>100MB（逗号分隔）"
      spellcheck="false"
    />
    <button onclick={revealCurrent} disabled={!canAct} title="在资源管理器中打开当前目录">📂</button>
    <button onclick={copyCurrent} disabled={!canAct} title="复制当前目录路径">📋</button>
    <button
      class="toggle icon"
      class:on={active.showFree}
      onclick={toggleFree}
      disabled={currentRootId < 0 || !active.rootIsVolume}
      title={active.rootIsVolume ? "显示可用空间（扫描时快照，不计入目录总量）" : "仅扫描整个卷（如 C:\\）时可用"}
    >
      ◫
    </button>
    <button
      class="toggle icon"
      class:on={active.showUnacc}
      onclick={toggleUnacc}
      disabled={currentRootId < 0 || !active.rootIsVolume}
      title={active.rootIsVolume ? "显示不可访问区域（大小未知）" : "仅扫描整个卷时可用"}
    >
      ⛔
    </button>
    <span class="depth-ctl" title="嵌套层级（1–8）">
      <button onclick={depthDown} disabled={active.depth <= 1}>−</button>
      <span class="depth-val">{active.depth}</span>
      <button onclick={depthUp} disabled={active.depth >= 8}>+</button>
    </span>
    <button
      class="toggle icon"
      class:on={active.topOpen}
      onclick={() => void toggleTop()}
      disabled={currentRootId < 0}
      title="最大文件 Top 100"
    >
      🏆
    </button>
  </header>

  <nav class="crumbs">
    {#if active.navStack.length === 0}
      {#if active.scanning}
        <span class="muted">正在扫描 {active.path} …</span>
      {:else}
        <span class="muted">未加载任何扫描结果</span>
      {/if}
    {:else}
      {#each active.navStack as crumb, i (crumb.id)}
        {#if i > 0}<span class="sep">›</span>{/if}
        {#if i === active.navStack.length - 1}
          <span class="crumb current">{crumb.name}</span>
        {:else}
          <button class="crumb" onclick={() => jump(i)}>{crumb.name}</button>
        {/if}
      {/each}
    {/if}
  </nav>

  {#if active.scanning}
    <div class="scanbar">
      <div class="indeterminate"></div>
      <span class="scaninfo">
        {#if active.paused}
          ⏸ 已暂停 · 点击「▶ 继续」恢复扫描
        {:else if active.progress}
          已扫描 {active.progress.files.toLocaleString()} 文件 / {active.progress.dirs.toLocaleString()} 目录 · {fmtBytes(active.progress.bytes)}
          {#if active.progress.usedBytes > 0}
            · 预计剩余 <b>{active.etaText}</b>
          {/if}
          <span class="cur">{active.progress.current}</span>
        {:else}
          准备扫描…
        {/if}
      </span>
    </div>
  {/if}

  {#if active.errorMsg && !active.scanning}
    <div class="error">{active.errorMsg}</div>
  {/if}

  <main bind:this={mainEl}>
    {#if currentRootId >= 0 || active.scanning}
      <Treemap
        sessionId={active.id}
        rootId={currentRootId}
        depth={active.depth}
        scanGen={active.scanGen}
        scanning={active.scanning}
        preview={active.preview}
        progress={active.progress}
        showFree={active.showFree}
        showUnacc={active.showUnacc}
        filterText={active.filterText}
        appearance={appearance}
        onDrill={drill}
        onUp={goUp}
      />
    {:else}
      <div class="welcome">
        <h1>🔍 Disk Sniffer <span class="ver-pill">v{APP_VERSION}</span></h1>
        <p class="muted">选择磁盘或自定义目录，开始分析空间占用。</p>
        <div class="drives">
          {#each drives as d (d.mount)}
            <button onclick={() => scan(active, d.mount)}>
              <b>{d.mount}</b>
              <span>共 {fmtBytes(d.total)} · 可用 {fmtBytes(d.free)}</span>
            </button>
          {/each}
          <button onclick={customScan}>
            <b>📁 自定义…</b>
            <span>选择要扫描的文件夹</span>
          </button>
        </div>
        {#if !isTauri}
          <p class="hint muted">当前为浏览器 Mock 模式，数据为随机生成的演示数据。</p>
        {/if}
      </div>
    {/if}

    {#if active.topOpen && currentRootId >= 0}
      <aside class="top-panel">
        <div class="top-head">
          <span>最大文件 Top 100</span>
          <button onclick={() => (active.topOpen = false)} title="关闭">×</button>
        </div>
        <div class="top-list">
          {#each active.topFiles as f (f.id)}
            <button class="top-item" onclick={() => void locateFile(f)} title={f.path}>
              <span class="top-name">{f.name}</span>
              <span class="top-size">{fmtBytes(f.size)}</span>
            </button>
          {:else}
            <p class="muted top-empty">扫描完成后显示最大的文件</p>
          {/each}
        </div>
      </aside>
    {/if}
  </main>

  <footer>
    {#if active.summary && !active.scanning && !active.summary.cancelled}
      <span>总大小 <b>{fmtBytes(active.summary.totalSize)}</b></span>
      <span>{active.summary.files.toLocaleString()} 文件 · {active.summary.dirs.toLocaleString()} 目录</span>
      {#if active.summary.errors + active.summary.skipped > 0}
        <span class="muted">{active.summary.errors + active.summary.skipped} 项跳过/出错</span>
      {/if}
      <span class="muted">耗时 {(active.summary.durationMs / 1000).toFixed(1)}s</span>
    {:else}
      <span class="muted">左键单击进入下一级 · 右键单击返回上一级 · 过滤支持 *.jpg 与 >100MB</span>
    {/if}
  </footer>

  {#if pendingClose}
    <div
      class="modal-overlay"
      role="button"
      tabindex="-1"
      onclick={() => (pendingClose = null)}
      onkeydown={(e) => e.key === "Enter" && (pendingClose = null)}
    >
      <div
        class="modal"
        role="dialog"
        aria-modal="true"
        aria-label="关闭标签"
        tabindex="-1"
        onclick={(e) => e.stopPropagation()}
        onkeydown={(e) => e.stopPropagation()}
      >
        <h2>关闭标签</h2>
        <p>确定关闭标签「{pendingClose.label}」？</p>
        {#if pendingClose.scanning}
          <p class="muted">该标签正在扫描，关闭将自动取消扫描。</p>
        {/if}
        <div class="set-actions">
          <span class="flex-spacer"></span>
          <button onclick={() => (pendingClose = null)}>取消</button>
          <button class="primary" onclick={doCloseTab}>关闭</button>
        </div>
      </div>
    </div>
  {/if}

  {#if settingsOpen}
    <div class="settings-page">
      <div class="settings-inner">
        <div class="settings-head">
          <h2>设置</h2>
          <button onclick={() => (settingsOpen = false)}>← 返回</button>
        </div>
        <h3>扫描</h3>
        <div class="set-row align-top">
          <span>排除规则</span>
          <textarea
            class="excludes"
            bind:value={excludesText}
            rows="4"
            spellcheck="false"
            placeholder="每行一个名称或路径，如 node_modules"></textarea>
        </div>
        <p class="muted hint">
          名称匹配任意层级（大小写不敏感）；含路径分隔符时按路径前缀匹配。下次扫描起生效。
        </p>
        <div class="set-row">
          <span>扫描引擎</span>
          <select bind:value={engine}>
            {#each ENGINES as e (e.id)}
              <option value={e.id}>{e.name}</option>
            {/each}
          </select>
        </div>
        <p class="muted hint">
          MFT 直读仅对 NTFS 卷根且需要管理员权限，失败会自动回退标准遍历。
        </p>
        <h3>显示</h3>
        <label class="set-row">
          <input type="checkbox" bind:checked={previewEnabled} />
          <span>实时预览（扫描进行时显示分块，关闭后等完成再显示）</span>
        </label>
        <div class="set-row">
          <span>帧间隔</span>
          <select bind:value={frameInterval}>
            <option value={100}>100ms（更快）</option>
            <option value={200}>200ms</option>
            <option value={500}>500ms（默认）</option>
          </select>
        </div>
        <h3>外观</h3>
        <div class="set-row">
          <span>着色方法</span>
          <div class="preset-row">
            {#each PRESETS as p (p.id)}
              <button
                class="preset"
                class:on={appearance.method === p.id}
                onclick={() => (appearance.method = p.id)}
              >
                {p.name}
              </button>
            {/each}
          </div>
        </div>
        {#if appearance.method === "custom"}
          <div class="set-row">
            <span>基色</span>
            <input type="range" min="0" max="360" bind:value={appearance.customHue} />
          </div>
        {/if}
        <p class="muted about">字号随方块大小连续自适应。</p>
        <h3>文件类型配色</h3>
        <p class="muted hint">
          后缀匹配的文件方块使用对应颜色；目录与其余文件沿用上方的着色方法。同一后缀被多个类型命中时，靠前的优先。
        </p>
        <div class="type-list">
          {#each appearance.typeColors as t, i (i)}
            <div class="type-row">
              <input class="type-name" bind:value={t.name} placeholder="名称" aria-label="类型名称" />
              <input
                class="type-ext"
                value={t.extensions.join(" ")}
                oninput={(e) => (t.extensions = splitExtensions(e.currentTarget.value))}
                placeholder="后缀，如 jpg png webp"
                aria-label="后缀"
                spellcheck="false"
              />
              <button
                class="type-swatch"
                class:on={picking === i}
                style="background: {t.color}"
                title="选择颜色"
                aria-label="选择颜色"
                onclick={() => (picking = picking === i ? -1 : i)}
              ></button>
              <button
                class="type-del"
                title="删除此类型"
                aria-label="删除此类型"
                onclick={() => removeType(i)}
              >
                ×
              </button>
            </div>
            {#if picking === i}
              <ColorPicker value={t.color} onchange={(hex) => (t.color = hex)} />
            {/if}
          {/each}
        </div>
        <button class="type-add" onclick={addType}>＋ 添加类型</button>

        <h3>MCP 接入</h3>
        <p class="muted hint">
          让 DSH / Claude Desktop / Cursor 等 agent 直接查询磁盘占用（只读，数据不出本机）。
        </p>
        <div class="mcp-row">
          <span class="mcp-light" class:on={mcpView?.alive} class:warn={mcpView && !mcpView.alive}></span>
          <span class="mcp-state">{mcpStatusText}</span>
          <span class="flex-spacer"></span>
          <button onclick={copyAccessBundle} disabled={!mcp}>复制接入指令</button>
          <button class="primary" onclick={installToDsh} disabled={!mcp?.dshAvailable || mcpInstalling}>
            {mcpInstalling ? "安装中…" : "一键安装到 DSH"}
          </button>
          <button onclick={() => (mcpGuideOpen = !mcpGuideOpen)}>
            {mcpGuideOpen ? "收起指南" : "接入指南"}
          </button>
        </div>
        {#if mcp && !mcp.dshDetected}
          <p class="muted hint">未检测到 DSH：请先安装并启动一次 DSH 桌面端。</p>
        {:else if mcp && !mcp.dshAvailable}
          <p class="muted hint">未找到 dsh-panel：先启动一次 DSH 桌面端，或复制接入指令手动安装。</p>
        {/if}
        {#if mcpMsg}
          <p class="mcp-msg">{mcpMsg}</p>
        {/if}
        {#if mcpGuideOpen}
          <div class="mcp-guide">
            <h4>DSH</h4>
            <p>
              点「一键安装到 DSH」写入 <code>{mcp?.dshProfile}</code> profile，或在终端执行：
            </p>
            <pre>{mcp?.dshCommand}</pre>
            <p class="muted">
              新机器上先启动一次 DSH 桌面端（会生成 dsh-panel 命令）再点安装；装好后新开 DSH
              会话即可看到 mcp__disk-sniffer__* 工具，网关在线时会热加载。
            </p>

            <h4>配套 Skill</h4>
            <p>
              Skill 会告诉 agent 何时使用这些工具、如何汇报结果。「复制接入指令」会连同 Skill
              原文一起复制；「一键安装到 DSH」会同时写入 MCP 配置与
              <code>~/.dsh/skills/disk-sniffer/SKILL.md</code>。
            </p>

            <h4>Claude Desktop</h4>
            <p>编辑 <code>%APPDATA%\Claude\claude_desktop_config.json</code>，加入：</p>
            <pre>{mcpJson}</pre>
            <p><button onclick={() => copyText(mcpJson, "JSON 配置已复制")}>复制 JSON</button></p>

            <h4>Cursor / 其它兼容 mcpServers 的客户端</h4>
            <p>
              把上面的 JSON 写进 <code>%USERPROFILE%\.cursor\mcp.json</code>（或对应客户端的配置文件）。
            </p>

            <h4>通用 stdio</h4>
            <p>
              命令：<code>{mcp?.serverPath ?? "disk-sniffer-mcp.exe"}</code>，参数：无。
            </p>
          </div>
        {/if}

        <h3>软件更新</h3>
        <div class="set-row">
          <span>当前版本 v{APP_VERSION}</span>
          <span class="flex-spacer"></span>
          <button onclick={() => void checkForUpdates()} disabled={updateChecking || updateBusy}>
            {updateChecking ? "检查中…" : "检查更新"}
          </button>
        </div>
        <label class="set-row">
          <input type="checkbox" bind:checked={updateProxy} />
          <span>使用系统代理（默认关闭：强制直连，不走代理）</span>
        </label>
        {#if updateMsg}
          <p class="muted hint">{updateMsg}</p>
        {/if}
        {#if updateInfo}
          <div class="update-card">
            <p><b>发现新版本 v{updateInfo.version}</b>（当前 v{updateInfo.current}）</p>
            {#if updateInfo.notes}
              <p class="muted update-notes">{updateInfo.notes}</p>
            {/if}
            <button class="primary" onclick={() => void downloadAndInstall()} disabled={updateBusy}>
              {updateBusy ? "更新中…" : "下载并安装"}
            </button>
          </div>
        {/if}

        <div class="set-actions">
          <button onclick={resetSettings}>恢复默认</button>
          <span class="mcp-msg">{settingsMsg}</span>
          <span class="flex-spacer"></span>
          <button class="primary" onclick={saveSettings}>保存</button>
          <button onclick={() => (settingsOpen = false)}>返回</button>
        </div>
        <p class="muted about">Disk Sniffer v{APP_VERSION} · 设置保存在浏览器本地存储</p>
      </div>
    </div>
  {/if}
</div>
