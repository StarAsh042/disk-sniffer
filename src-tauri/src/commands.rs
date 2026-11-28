//! Tauri 命令层：前端 invoke 的入口。

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, State};

use crate::layout;
use crate::scan;
use crate::state::{AppState, Kind, Tree};

/// 单次布局最多返回的矩形数量，保护前端渲染。
const MAX_RECTS: usize = 10000;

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
    state: State<'_, Arc<AppState>>,
    path: String,
) -> Result<(), String> {
    if state.scanning.load(Ordering::SeqCst) {
        return Err("已有扫描正在进行，请先取消".into());
    }
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        return Err(format!("路径不存在或不是目录：{path}"));
    }
    state.cancel.store(false, Ordering::SeqCst);
    state.scanning.store(true, Ordering::SeqCst);
    let st = state.inner().clone();
    std::thread::spawn(move || scan::run_scan(app, st, path));
    Ok(())
}

#[tauri::command]
pub async fn cancel_scan(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    state.cancel.store(true, Ordering::SeqCst);
    Ok(())
}

/// 前端在挂载与窗口缩放时同步内容区尺寸，实时预览帧按此尺寸布局。
#[tauri::command]
pub async fn set_viewport(
    state: State<'_, Arc<AppState>>,
    width: f64,
    height: f64,
) -> Result<(), String> {
    *state.viewport.lock().unwrap_or_else(|e| e.into_inner()) = (width, height);
    Ok(())
}

/// 暂停/继续当前扫描，返回切换后的暂停状态。
#[tauri::command]
pub async fn toggle_pause(state: State<'_, Arc<AppState>>) -> Result<bool, String> {
    if !state.scanning.load(Ordering::SeqCst) {
        return Err("没有进行中的扫描".into());
    }
    let next = !state.paused.load(Ordering::SeqCst);
    state.paused.store(next, Ordering::SeqCst);
    Ok(next)
}

/// 设置可用空间 / 不可访问空间的显示开关（实时预览与布局共用）。
#[tauri::command]
pub async fn set_show_flags(
    state: State<'_, Arc<AppState>>,
    free: bool,
    unaccessible: bool,
) -> Result<(), String> {
    state.show_free.store(free, Ordering::SeqCst);
    state.show_unaccessible.store(unaccessible, Ordering::SeqCst);
    Ok(())
}

/// 设置实时预览帧间隔（毫秒）。
#[tauri::command]
pub async fn set_frame_interval(
    state: State<'_, Arc<AppState>>,
    interval_ms: u64,
) -> Result<(), String> {
    state.frame_interval_ms.store(interval_ms, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub async fn layout_tree(
    state: State<'_, Arc<AppState>>,
    root_id: u32,
    width: f64,
    height: f64,
    depth: u32,
) -> Result<Vec<layout::RectNode>, String> {
    let tree = current_tree(&state)?;
    if root_id as usize >= tree.arena.len() {
        return Err(format!("无效的节点 id：{root_id}"));
    }
    let depth = depth.clamp(1, 8);
    let show_free = state.show_free.load(Ordering::Relaxed);
    let show_unaccessible = state.show_unaccessible.load(Ordering::Relaxed);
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
pub async fn node_path(state: State<'_, Arc<AppState>>, id: u32) -> Result<String, String> {
    let tree = current_tree(&state)?;
    if id as usize >= tree.arena.len() {
        return Err(format!("无效的节点 id：{id}"));
    }
    Ok(path_of(&tree, id))
}

#[tauri::command]
pub async fn reveal_node(state: State<'_, Arc<AppState>>, id: u32) -> Result<(), String> {
    let tree = current_tree(&state)?;
    if id as usize >= tree.arena.len() {
        return Err(format!("无效的节点 id：{id}"));
    }
    let is_dir = tree.arena[id as usize].kind == Kind::Dir;
    let path = path_of(&tree, id);
    open_in_explorer(&path, is_dir);
    Ok(())
}

fn current_tree(state: &State<'_, Arc<AppState>>) -> Result<Tree, String> {
    state
        .tree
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
