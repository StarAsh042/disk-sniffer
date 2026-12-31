//! Tauri 命令层：前端 invoke 的入口。
//!
//! 所有与扫描状态相关的命令都按前端传入的 sessionId 路由，
//! 支持多标签并行扫描、互不干扰。

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, State};

use crate::layout;
use crate::mcp;
use crate::scan;
use crate::state::{AppState, Kind, SessionScanState, Tree};

/// 单次布局最多返回的矩形数量，保护前端渲染。
const MAX_RECTS: usize = 10000;

/// 取指定会话的扫描状态。
fn st_of(state: &State<'_, Arc<AppState>>, session: &str) -> Arc<SessionScanState> {
    state.inner().session(session)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveInfo {
    pub mount: String,
    pub total: u64,
    pub free: u64,
}

#[tauri::command]
pub async fn list_drives() -> Vec<DriveInfo> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .iter()
        .map(|d| DriveInfo {
            mount: d.mount_point().to_string_lossy().into_owned(),
            total: d.total_space(),
            free: d.available_space(),
        })
        .collect()
}

#[tauri::command]
pub async fn start_scan(
    app: AppHandle,
    session: String,
    state: State<'_, Arc<AppState>>,
    path: String,
    excludes: Option<Vec<String>>,
    engine: Option<String>,
) -> Result<(), String> {
    let st = st_of(&state, &session);
    if st.scanning.load(Ordering::SeqCst) {
        return Err("已有扫描正在进行，请先取消".into());
    }
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        return Err(format!("路径不存在或不是目录：{path}"));
    }
    // 排除规则只影响本轮扫描：名称（任意层级）或路径前缀
    *st.excludes.lock().unwrap_or_else(|e| e.into_inner()) = excludes.unwrap_or_default();
    // 扫描引擎：自动 / MFT / 遍历（MFT 不可用时自动回退）
    *st.engine.lock().unwrap_or_else(|e| e.into_inner()) =
        crate::state::ScanEngine::parse(engine.as_deref().unwrap_or("auto"));
    st.cancel.store(false, Ordering::SeqCst);
    st.paused.store(false, Ordering::SeqCst); // 新扫描永远从非暂停开始
    st.frame_request.store(false, Ordering::SeqCst);
    st.scanning.store(true, Ordering::SeqCst);
    std::thread::spawn(move || scan::run_scan(app, session, st, path));
    Ok(())
}

#[tauri::command]
pub async fn cancel_scan(session: String, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    let st = st_of(&state, &session);
    st.cancel.store(true, Ordering::SeqCst);
    // 等待扫描线程退出（取消通常即时；上限 3 秒），
    // 保证前端翻回「扫描」按钮后可立即重新扫描
    for _ in 0..150 {
        if !st.scanning.load(Ordering::SeqCst) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

/// 前端在挂载与窗口缩放时同步内容区尺寸，实时预览帧按此尺寸布局。
#[tauri::command]
pub async fn set_viewport(
    session: String,
    state: State<'_, Arc<AppState>>,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let st = st_of(&state, &session);
    *st.viewport.lock().unwrap_or_else(|e| e.into_inner()) = (width, height);
    Ok(())
}

/// 暂停/继续当前扫描，返回切换后的暂停状态。
#[tauri::command]
pub async fn toggle_pause(
    session: String,
    state: State<'_, Arc<AppState>>,
) -> Result<bool, String> {
    let st = st_of(&state, &session);
    if !st.scanning.load(Ordering::SeqCst) {
        return Err("没有进行中的扫描".into());
    }
    let next = !st.paused.load(Ordering::SeqCst);
    st.paused.store(next, Ordering::SeqCst);
    Ok(next)
}

/// 设置可用空间 / 不可访问空间的显示开关（实时预览与布局共用）。
/// 扫描中（含暂停）切换时请求扫描线程立即补一帧，画面马上反映新开关。
#[tauri::command]
pub async fn set_show_flags(
    session: String,
    state: State<'_, Arc<AppState>>,
    free: bool,
    unaccessible: bool,
) -> Result<(), String> {
    let st = st_of(&state, &session);
    st.show_free.store(free, Ordering::SeqCst);
    st.show_unaccessible.store(unaccessible, Ordering::SeqCst);
    request_frame(&st);
    Ok(())
}

/// 校验预览根节点 id 在当前树范围内（越界 id 会让布局取不到节点）。
fn validate_preview_root(tree: &Tree, root_id: u32) -> Result<(), String> {
    if (root_id as usize) < tree.arena.len() {
        Ok(())
    } else {
        Err(format!("预览根节点不存在：{root_id}"))
    }
}

/// 设置实时预览根节点（扫描中前端导航时调用，帧按该子树布局）。
/// 同时请求立即补一帧：暂停期间没有周期帧，没有这一步，暂停后进入/返回上一级
/// 只会改层级链接而画面不动。
#[tauri::command]
pub async fn set_preview_root(
    session: String,
    state: State<'_, Arc<AppState>>,
    root_id: u32,
) -> Result<(), String> {
    let st = st_of(&state, &session);
    if let Some(tree) = st.tree.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        validate_preview_root(tree, root_id)?;
    }
    *st.preview_root.lock().unwrap_or_else(|e| e.into_inner()) = root_id;
    request_frame(&st);
    Ok(())
}

/// 扫描进行中时请求扫描线程立即补一帧（预览根 / 显示开关变化后调用）。
fn request_frame(st: &SessionScanState) {
    if st.scanning.load(Ordering::SeqCst) {
        st.frame_request.store(true, Ordering::SeqCst);
    }
}

/// 设置实时预览帧间隔（毫秒）。
#[tauri::command]
pub async fn set_frame_interval(
    session: String,
    state: State<'_, Arc<AppState>>,
    interval_ms: u64,
) -> Result<(), String> {
    st_of(&state, &session)
        .frame_interval_ms
        .store(interval_ms, Ordering::SeqCst);
    Ok(())
}

/// 打开文件夹选择对话框，返回所选路径（取消返回 None）。
#[tauri::command]
pub async fn pick_folder() -> Result<Option<String>, String> {
    let picked = rfd::AsyncFileDialog::new()
        .set_title("选择要扫描的文件夹")
        .pick_folder()
        .await
        .map(|h| h.path().to_string_lossy().into_owned());
    Ok(picked)
}

#[tauri::command]
pub async fn layout_tree(
    session: String,
    state: State<'_, Arc<AppState>>,
    root_id: u32,
    width: f64,
    height: f64,
    depth: u32,
) -> Result<Vec<layout::RectNode>, String> {
    let st = st_of(&state, &session);
    let tree = current_tree(&st)?;
    if root_id as usize >= tree.arena.len() {
        return Err(format!("无效的节点 id：{root_id}"));
    }
    let depth = depth.clamp(1, 8);
    let show_free = st.show_free.load(Ordering::Relaxed);
    let show_unaccessible = st.show_unaccessible.load(Ordering::Relaxed);
    Ok(layout::layout(
        &tree.arena,
        root_id,
        width,
        height,
        depth,
        MAX_RECTS,
        show_free,
        show_unaccessible,
    ))
}

#[tauri::command]
pub async fn node_path(
    session: String,
    state: State<'_, Arc<AppState>>,
    id: u32,
) -> Result<String, String> {
    let st = st_of(&state, &session);
    let tree = current_tree(&st)?;
    if id as usize >= tree.arena.len() {
        return Err(format!("无效的节点 id：{id}"));
    }
    Ok(path_of(&tree, id))
}

#[tauri::command]
pub async fn reveal_node(
    session: String,
    state: State<'_, Arc<AppState>>,
    id: u32,
) -> Result<(), String> {
    let st = st_of(&state, &session);
    let tree = current_tree(&st)?;
    if id as usize >= tree.arena.len() {
        return Err(format!("无效的节点 id：{id}"));
    }
    let is_dir = tree.arena[id as usize].kind == Kind::Dir;
    let path = path_of(&tree, id);
    open_in_explorer(&path, is_dir);
    Ok(())
}

// ---------- MCP 接入 ----------

/// MCP 接入信息：MCP 程序路径、DSH 接入指令与检测结果。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSetup {
    server_path: Option<String>,
    dsh_command: String,
    /// dsh-panel 可用（可以一键安装 MCP / Skill）
    dsh_available: bool,
    /// 检测到 DSH（dsh-panel 或 ~/.dsh 任一存在）
    dsh_detected: bool,
    dsh_profile: String,
}

/// MCP 服务器心跳状态（设置页的连接指示灯）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStatusView {
    alive: bool,
    pid: u32,
    server_version: String,
    client_name: Option<String>,
    client_version: Option<String>,
    last_seen_ms_ago: u64,
}

/// DSH profile：桌面端固定为 desktop。
const DSH_PROFILE: &str = "desktop";

/// 查找 disk-sniffer-mcp 可执行文件：
/// 环境变量 `DISK_SNIFFER_MCP` → 主程序同目录（安装包随附的 externalBin 或 cargo 输出目录）。
/// 仅在调试构建中回退到当前目录下的 target/{debug,release}，发布版不依赖当前目录。
fn mcp_server_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("DISK_SNIFFER_MCP").map(PathBuf::from) {
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(PathBuf::from))
    {
        let sibling = dir.join("disk-sniffer-mcp.exe");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    #[cfg(debug_assertions)]
    {
        let cwd = std::env::current_dir().ok()?;
        for base in [cwd.clone(), cwd.join("src-tauri")] {
            for profile in ["debug", "release"] {
                let p = base
                    .join("target")
                    .join(profile)
                    .join("disk-sniffer-mcp.exe");
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// DSH 主目录：`$DSH_HOME` 或 `%USERPROFILE%\.dsh`。
fn dsh_home() -> PathBuf {
    if let Some(h) = std::env::var_os("DSH_HOME") {
        return PathBuf::from(h);
    }
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".dsh")
}

/// 找到的 dsh-panel：路径 + 是否已在 PATH 上。
struct DshPanel {
    path: PathBuf,
    on_path: bool,
}

/// 运行外部命令用的 shell：Windows 上是 `cmd`，并隐藏控制台窗口
/// （GUI 程序里不隐藏的话，设置页一打开就会闪一下黑框）。
#[cfg(target_os = "windows")]
fn shell() -> std::process::Command {
    use std::os::windows::process::CommandExt;
    /// CreateProcess 的 CREATE_NO_WINDOW
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut c = std::process::Command::new("cmd");
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

#[cfg(not(target_os = "windows"))]
fn shell() -> std::process::Command {
    std::process::Command::new("sh")
}

/// 解析 dsh-panel：PATH 优先（`where` / `command -v`），
/// 其次 npm 全局目录（DSH 宿主启动时会写 shim，新机器上常常还没进 PATH）。
fn dsh_panel() -> Option<DshPanel> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = shell().args(["/C", "where dsh-panel"]).output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let lines: Vec<PathBuf> = text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(PathBuf::from)
                    .collect();
                // where 会同时列出无扩展名的 sh 垫片与 .cmd；cmd 只能执行 .cmd
                if let Some(p) = lines
                    .iter()
                    .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd")))
                {
                    return Some(DshPanel {
                        path: p.clone(),
                        on_path: true,
                    });
                }
                if let Some(p) = lines.into_iter().next() {
                    return Some(DshPanel {
                        path: p,
                        on_path: true,
                    });
                }
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let p = PathBuf::from(appdata).join("npm").join("dsh-panel.cmd");
            if p.is_file() {
                return Some(DshPanel {
                    path: p,
                    on_path: false,
                });
            }
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        let out = shell().args(["-c", "command -v dsh-panel"]).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(DshPanel {
                path: PathBuf::from(s),
                on_path: true,
            })
        }
    }
}

#[cfg(test)]
fn dsh_panel_available() -> bool {
    dsh_panel().is_some()
}

fn dsh_command_for(server: &str, panel: Option<&DshPanel>) -> String {
    let exe = match panel {
        Some(p) if !p.on_path => {
            let path = p.path.to_string_lossy();
            if path.contains(' ') {
                format!("\"{path}\"")
            } else {
                path.into_owned()
            }
        }
        _ => "dsh-panel".into(),
    };
    format!(
        "{exe} mcp add --name disk-sniffer --stdio --command \"{server}\" --profile {DSH_PROFILE}"
    )
}

/// 设置页打开时读取：MCP 程序在哪、可复制的接入指令、能否一键装进 DSH。
#[tauri::command]
pub async fn mcp_setup() -> McpSetup {
    let server_path = mcp_server_path();
    let server = server_path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "disk-sniffer-mcp.exe".into());
    let panel = dsh_panel();
    let home = dsh_home();
    McpSetup {
        server_path: server_path.map(|p| p.to_string_lossy().into_owned()),
        dsh_command: dsh_command_for(&server, panel.as_ref()),
        dsh_available: panel.is_some(),
        dsh_detected: home.is_dir() || panel.is_some(),
        dsh_profile: DSH_PROFILE.into(),
    }
}

/// 读取 MCP 服务器心跳（从未启动过返回 null）。
#[tauri::command]
pub async fn mcp_status() -> Option<McpStatusView> {
    let s = mcp::status::read_status()?;
    Some(McpStatusView {
        alive: mcp::status::is_alive(&s),
        pid: s.pid,
        server_version: s.server_version,
        client_name: s.client.as_ref().map(|c| c.name.clone()),
        client_version: s.client.as_ref().map(|c| c.version.clone()),
        last_seen_ms_ago: mcp::status::now_ms().saturating_sub(s.last_seen),
    })
}

/// 运行 dsh-panel 命令。
///
/// Windows 上必须把整条命令作为**原始参数**交给 cmd：Rust 默认会把参数里的
/// 引号转义成 `\"`，而 cmd 不认这种转义，含空格的路径（`C:\Program Files\…`）
/// 会被拆成多个参数，写进 DSH 配置的就是半截路径。
fn run_dsh_panel(cmd: &str, panel_dir: Option<&Path>) -> Result<std::process::Output, String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let mut c = shell();
        // 把 dsh-panel 所在目录放进 PATH：新机器上它可能还没进用户 PATH
        if let Some(dir) = panel_dir {
            let old = std::env::var_os("PATH").unwrap_or_default();
            let mut paths = vec![dir.to_path_buf()];
            paths.extend(std::env::split_paths(&old));
            if let Ok(joined) = std::env::join_paths(paths) {
                c.env("PATH", joined);
            }
        }
        c.arg("/C")
            .raw_arg(cmd)
            .output()
            .map_err(|e| format!("无法运行 dsh-panel：{e}"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = panel_dir;
        shell()
            .args(["-c", cmd])
            .output()
            .map_err(|e| format!("无法运行 dsh-panel：{e}"))
    }
}

/// 一键把 disk-sniffer MCP 与配套 Skill 写进 DSH，返回两边结果。
#[tauri::command]
pub async fn install_mcp_dsh(profile: Option<String>) -> Result<String, String> {
    let server = mcp_server_path().ok_or(
        "找不到 disk-sniffer-mcp.exe：它应随安装包与主程序放在同一目录（开发环境请先运行 npm run stage:mcp，或设置环境变量 DISK_SNIFFER_MCP）",
    )?;
    let panel = dsh_panel().ok_or(
        "未检测到 dsh-panel：请先启动一次 DSH 桌面端，或把它的 npm 全局 bin 目录加入 PATH",
    )?;
    let panel_dir = panel.path.parent().map(Path::to_path_buf);
    let profile = profile
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| DSH_PROFILE.into());
    // 先移除同名旧条目（失败无所谓：本来就没有）：上次安装若留下损坏配置，点击即修复
    let _ = run_dsh_panel(
        &format!("dsh-panel mcp remove disk-sniffer --profile {profile} --yes"),
        panel_dir.as_deref(),
    );
    let cmd = format!(
        "dsh-panel mcp add --name disk-sniffer --stdio --command \"{}\" --profile {}",
        server.to_string_lossy(),
        profile
    );
    let output = run_dsh_panel(&cmd, panel_dir.as_deref())?;
    let mut text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !err.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&err);
    }
    if output.status.success() {
        let mcp_msg = if text.is_empty() {
            "已写入 DSH 配置".to_string()
        } else {
            text
        };
        // MCP 与 Skill 一起装：Skill 失败不掩盖 MCP 的成功，逐条报告
        let skill_msg = install_skill_to_dsh()
            .map(|p| format!("Skill 已安装：{p}"))
            .unwrap_or_else(|e| format!("Skill 安装失败：{e}"));
        Ok(format!("{mcp_msg}\n{skill_msg}"))
    } else {
        Err(format!("安装失败（{}）：{}", output.status, text))
    }
}

/// 内置的 disk-sniffer Skill（随程序嵌入，不依赖安装目录里的文件）。
const DISK_SNIFFER_SKILL: &str = include_str!("../../skills/disk-sniffer/SKILL.md");

/// 配套 Skill 的原文（设置页「复制接入指令」用）。
#[tauri::command]
pub async fn mcp_skill_content() -> String {
    DISK_SNIFFER_SKILL.into()
}

fn install_skill_to_dsh() -> Result<String, String> {
    let home = dsh_home();
    if !home.is_dir() {
        return Err(format!("未检测到 DSH（{} 不存在）", home.display()));
    }
    let dir = home.join("skills").join("disk-sniffer");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
    let path = dir.join("SKILL.md");
    std::fs::write(&path, DISK_SNIFFER_SKILL)
        .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    Ok(path.to_string_lossy().into_owned())
}

// ---------- 最大文件面板 ----------

/// 最大文件列表的一行。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    id: u32,
    name: String,
    path: String,
    size: u64,
    parent_id: u32,
}

/// 导航链的一节。
#[derive(Serialize)]
pub struct NavEntry {
    id: u32,
    name: String,
}

/// 全树最大的文件（默认 100，上限 1000）。
#[tauri::command]
pub async fn largest_files(
    session: String,
    state: State<'_, Arc<AppState>>,
    limit: Option<usize>,
) -> Result<Vec<FileEntry>, String> {
    let st = st_of(&state, &session);
    let tree = current_tree(&st)?;
    let limit = limit.unwrap_or(100).clamp(1, 1000);
    let mut files: Vec<(u32, u64)> = tree
        .arena
        .iter()
        .enumerate()
        .filter(|(_, n)| n.kind == Kind::File)
        .map(|(i, n)| (i as u32, n.size))
        .collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.1));
    files.truncate(limit);
    Ok(files
        .into_iter()
        .map(|(id, size)| {
            let n = &tree.arena[id as usize];
            FileEntry {
                id,
                name: n.name.clone(),
                path: path_of(&tree, id),
                size,
                parent_id: n.parent.unwrap_or(tree.root),
            }
        })
        .collect())
}

/// 从根到指定节点（含自身）的祖先链，用于从最大文件面板定位。
#[tauri::command]
pub async fn node_ancestors(
    session: String,
    state: State<'_, Arc<AppState>>,
    id: u32,
) -> Result<Vec<NavEntry>, String> {
    let st = st_of(&state, &session);
    let tree = current_tree(&st)?;
    if id as usize >= tree.arena.len() {
        return Err(format!("无效的节点 id：{id}"));
    }
    let mut chain = Vec::new();
    let mut cur = Some(id);
    while let Some(c) = cur {
        let n = &tree.arena[c as usize];
        chain.push(NavEntry {
            id: c,
            name: n.name.clone(),
        });
        cur = n.parent;
    }
    chain.reverse();
    Ok(chain)
}

fn current_tree(st: &Arc<SessionScanState>) -> Result<Tree, String> {
    st.tree
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| "还没有扫描结果，请先扫描".into())
}

/// 沿 parent 链重建完整路径。
fn path_of(tree: &Tree, id: u32) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = id;
    loop {
        if cur == tree.root {
            break;
        }
        let node = &tree.arena[cur as usize];
        parts.push(node.name.clone());
        match node.parent {
            Some(p) => cur = p,
            None => break,
        }
    }
    parts.reverse();
    let mut pb = PathBuf::from(&tree.root_path);
    for p in parts {
        pb.push(p);
    }
    pb.to_string_lossy().into_owned()
}

fn open_in_explorer(path: &str, is_dir: bool) {
    #[cfg(target_os = "windows")]
    {
        let _ = if is_dir {
            std::process::Command::new("explorer").arg(path).spawn()
        } else {
            std::process::Command::new("explorer")
                .args(["/select,", path])
                .spawn()
        };
    }
    #[cfg(target_os = "macos")]
    {
        let _ = if is_dir {
            std::process::Command::new("open").arg(path).spawn()
        } else {
            std::process::Command::new("open")
                .args(["-R", path])
                .spawn()
        };
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if is_dir {
            path.to_string()
        } else {
            PathBuf::from(path)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string())
        };
        let _ = std::process::Command::new("xdg-open").arg(target).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两个测试都会改 DSH_HOME 环境变量，串行执行。
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 回归：含空格的路径必须完整写进 DSH 配置。
    /// 曾因 Rust 对引号的 `\"` 转义（cmd 不认）被截成 `"C:\Program`，DSH 连接失败。
    /// 未安装 dsh-panel 时跳过；只写临时 DSH_HOME，不碰真实配置。
    #[test]
    fn dsh_install_keeps_paths_with_spaces() {
        if !dsh_panel_available() {
            return;
        }
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join("disk-sniffer-dsh-probe");
        let _ = std::fs::remove_dir_all(&home);
        let profile = home.join("profiles").join("test");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("package.json"), "{}").unwrap();
        std::fs::write(profile.join("cordis.patch.yml"), "[]").unwrap();

        let old = std::env::var_os("DSH_HOME");
        std::env::set_var("DSH_HOME", &home);
        let out = run_dsh_panel(
            "dsh-panel mcp add --name probe --stdio --command \"C:\\Program Files\\Probe\\probe.exe\" --profile test",
            None,
        );
        match old {
            Some(v) => std::env::set_var("DSH_HOME", v),
            None => std::env::remove_var("DSH_HOME"),
        }

        let out = out.expect("应能运行 dsh-panel");
        assert!(
            out.status.success(),
            "dsh-panel 失败: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let cfg = std::fs::read_to_string(profile.join("cordis.patch.yml")).unwrap();
        assert!(
            cfg.contains("C:\\Program Files\\Probe\\probe.exe"),
            "含空格的路径被截断: {cfg}"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    /// 配套 Skill 能装进 DSH 的全局技能目录，内容与内置原文一致。
    #[test]
    fn skill_installs_into_dsh_home() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join("disk-sniffer-dsh-skill-probe");
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();

        let old = std::env::var_os("DSH_HOME");
        std::env::set_var("DSH_HOME", &home);
        let result = install_skill_to_dsh();
        match old {
            Some(v) => std::env::set_var("DSH_HOME", v),
            None => std::env::remove_var("DSH_HOME"),
        }

        let path = result.expect("应能安装 Skill");
        let installed = std::fs::read_to_string(&path).unwrap();
        assert_eq!(installed, DISK_SNIFFER_SKILL);
        // Windows 检出可能是 CRLF：断言前统一行尾
        assert!(installed
            .replace("\r\n", "\n")
            .starts_with("---\nname: disk-sniffer"));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// 回归（D8）：set_preview_root 必须校验 root_id 在当前树范围内，越界 id 返回 Err 且不写入。
    #[test]
    fn audit_set_preview_root_rejects_out_of_bounds() {
        use tauri::Manager;
        let app = tauri::test::mock_app();
        app.manage(Arc::new(AppState::new()));
        let st = app
            .state::<Arc<AppState>>()
            .inner()
            .session("audit-session");
        *st.tree.lock().unwrap() = Some(Tree {
            arena: Arc::new(vec![crate::state::Node {
                name: "root".into(),
                parent: None,
                kind: Kind::Dir,
                size: 0,
                children: Vec::new(),
                pending: false,
            }]),
            root: 0,
            root_path: "C:\\audit".into(),
        });

        let ok = tauri::async_runtime::block_on(set_preview_root(
            "audit-session".into(),
            app.state::<Arc<AppState>>(),
            0,
        ));
        assert!(ok.is_ok(), "合法 root_id 应被接受：{ok:?}");
        assert_eq!(*st.preview_root.lock().unwrap(), 0);

        let bad = tauri::async_runtime::block_on(set_preview_root(
            "audit-session".into(),
            app.state::<Arc<AppState>>(),
            1,
        ));
        assert!(bad.is_err(), "越界 root_id 应返回 Err");
        assert_eq!(
            *st.preview_root.lock().unwrap(),
            0,
            "越界 root_id 不应写入预览根"
        );
    }

    /// validate_preview_root 直接单测：0 合法，len 与 len+1 越界。
    #[test]
    fn validate_preview_root_checks_arena_bounds() {
        let tree = Tree {
            arena: Arc::new(vec![crate::state::Node {
                name: "root".into(),
                parent: None,
                kind: Kind::Dir,
                size: 0,
                children: Vec::new(),
                pending: false,
            }]),
            root: 0,
            root_path: "C:\\audit".into(),
        };
        assert!(validate_preview_root(&tree, 0).is_ok());
        assert!(validate_preview_root(&tree, 1).is_err());
        assert!(validate_preview_root(&tree, u32::MAX).is_err());
    }
}
