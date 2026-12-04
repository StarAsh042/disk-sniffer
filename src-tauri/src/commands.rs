//! Tauri 命令层：前端 invoke 的入口。
//!
//! 所有与扫描状态相关的命令都按前端传入的 sessionId 路由，
//! 支持多标签并行扫描、互不干扰。

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, State};

use crate::layout;
use crate::scan;
use crate::state::{AppState, Kind, Tree, SessionScanState};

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
) -> Result<(), String> {
    let st = st_of(&state, &session);
    if st.scanning.load(Ordering::SeqCst) {
        return Err("已有扫描正在进行，请先取消".into());
    }
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        return Err(format!("路径不存在或不是目录：{path}"));
    }
    st.cancel.store(false, Ordering::SeqCst);
    st.paused.store(false, Ordering::SeqCst); // 新扫描永远从非暂停开始
    st.frame_request.store(false, Ordering::SeqCst);
    st.scanning.store(true, Ordering::SeqCst);
    std::thread::spawn(move || scan::run_scan(app, session, st, path));
    Ok(())
}

#[tauri::command]
pub async fn cancel_scan(
    session: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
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
pub async fn node_path(session: String, state: State<'_, Arc<AppState>>, id: u32) -> Result<String, String> {
    let st = st_of(&state, &session);
    let tree = current_tree(&st)?;
    if id as usize >= tree.arena.len() {
        return Err(format!("无效的节点 id：{id}"));
    }
    Ok(path_of(&tree, id))
}

#[tauri::command]
pub async fn reveal_node(session: String, state: State<'_, Arc<AppState>>, id: u32) -> Result<(), String> {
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
            std::process::Command::new("open").args(["-R", path]).spawn()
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
