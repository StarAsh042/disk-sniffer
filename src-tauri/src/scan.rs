//! 并行目录扫描与树构建。
//!
//! 使用 jwalk 多线程遍历；junction / symlink 一律不进入（防止环形链接死循环）。
//! 每个条目通过 fs::symlink_metadata 分类，文件再取一次 metadata 拿大小——
//! 这是 MVP 的保守实现，极限速度可参考 WizTree 换成 NTFS MFT 解析。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::Emitter;

use crate::layout::{self, RectNode};
use crate::state::{
    AppState, Kind, Node, ScanProgress, ScanSummary, Tree, FRAME_INTERVAL_MS, FRAME_MAX_DEPTH,
    FRAME_MAX_RECTS,
};

/// 实时预览帧事件（scan-frame）：扫描进行中的顶层浅布局。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanFramePayload {
    pub frame_index: u32,
    pub rects: Vec<RectNode>,
    pub width: f64,
    pub height: f64,
}

/// 文件入树时沿父链即时累加大小（增量聚合）：
/// 实时预览帧与扫描完成后的最终大小由此保持一致。
fn add_size_to_ancestors(arena: &mut [Node], start: u32, delta: u64) {
    let mut cur = start as usize;
    loop {
        arena[cur].size += delta;
        match arena[cur].parent {
            Some(p) => cur = p as usize,
            None => break,
        }
    }
}

/// 确保路径对应的目录节点存在，返回 (节点 id, 是否新创建)。
/// 父目录不存在时递归创建（罕见：正常情况下 jwalk 先产出父目录）。
fn ensure_dir(path: &Path, arena: &mut Vec<Node>, dir_index: &mut HashMap<PathBuf, u32>) -> (u32, bool) {
    if let Some(&id) = dir_index.get(path) {
        return (id, false);
    }
    let parent = match path.parent() {
        Some(p) if p != path => Some(ensure_dir(p, arena, dir_index).0),
        _ => None,
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let id = arena.len() as u32;
    arena.push(Node {
        name,
        parent,
        kind: Kind::Dir,
        size: 0,
        children: Vec::new(),
    });
    dir_index.insert(path.to_path_buf(), id);
    if let Some(p) = parent {
        arena[p as usize].children.push(id);
    }
    (id, true)
}

fn display_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

/// 扫描入口（运行在独立线程）。
pub fn run_scan(app: tauri::AppHandle, state: Arc<AppState>, root_path: String) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        scan_inner(&app, &state, &root_path)
    }));
    state.scanning.store(false, Ordering::SeqCst);
    if let Err(p) = result {
        let msg = if let Some(s) = p.downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = p.downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic".to_string()
        };
        let _ = app.emit("scan-error", format!("扫描线程异常退出：{msg}"));
    }
}

fn scan_inner(app: &tauri::AppHandle, state: &Arc<AppState>, root_path: &str) {
    let started = Instant::now();
    let files = AtomicU64::new(0);
    let dirs = AtomicU64::new(0);
    let bytes = AtomicU64::new(0);
    let errors = AtomicU64::new(0);
    let skipped = AtomicU64::new(0);
    let cancelled = AtomicBool::new(false);

    let root = PathBuf::from(root_path);
    let mut arena: Vec<Node> = Vec::new();
    let mut dir_index: HashMap<PathBuf, u32> = HashMap::new();

    // 根节点先建好，dir_index 里保证存在，后续 ensure_dir 都会命中它
    let root_id = arena.len() as u32;
    arena.push(Node {
        name: display_name(&root),
        parent: None,
        kind: Kind::Dir,
        size: 0,
        children: Vec::new(),
    });
    dir_index.insert(root.clone(), root_id);

    let mut last_emit = Instant::now();
    let mut last_dir = root_path.to_string();
    let mut frame_index: u32 = 0;

    let walk = jwalk::WalkDir::new(&root).process_read_dir(|_depth, _path, _state, children| {
        // junction / symlink 不深入，避免环形目录（Windows 旧版兼容 junction）导致死循环
        children.retain(|e| e.as_ref().map(|de| !de.file_type().is_symlink()).unwrap_or(true));
    });

    for entry in walk {
        if state.cancel.load(Ordering::Relaxed) {
            cancelled.store(true, Ordering::Relaxed);
            break;
        }
        let Ok(entry) = entry else {
            errors.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let path = entry.path().to_path_buf();
        // 再用 symlink_metadata 分类一次：reparse point（junction）也不记录
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            errors.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let ft = md.file_type();
        if ft.is_symlink() {
            skipped.fetch_add(1, Ordering::Relaxed);
            continue;
        }

        if ft.is_dir() {
            ensure_dir(&path, &mut arena, &mut dir_index);
            dirs.fetch_add(1, Ordering::Relaxed);
            if let Some(s) = path.to_str() {
                last_dir = s.to_string();
            }
        } else if ft.is_file() {
            let size = match std::fs::metadata(&path) {
                Ok(m) => m.len(),
                Err(_) => {
                    errors.fetch_add(1, Ordering::Relaxed);
                    0
                }
            };
            let parent = match path.parent() {
                Some(p) => ensure_dir(p, &mut arena, &mut dir_index).0,
                None => root_id,
            };
            let id = arena.len() as u32;
            let name = entry.file_name().to_string_lossy().into_owned();
            arena.push(Node {
                name,
                parent: Some(parent),
                kind: Kind::File,
                size,
                children: Vec::new(),
            });
            arena[parent as usize].children.push(id);
            add_size_to_ancestors(&mut arena, id, size);
            files.fetch_add(1, Ordering::Relaxed);
            bytes.fetch_add(size, Ordering::Relaxed);
        }

        // 节流：按帧间隔推送实时预览帧与进度
        let now = Instant::now();
        if now.duration_since(last_emit) >= Duration::from_millis(FRAME_INTERVAL_MS) {
            last_emit = now;
            frame_index += 1;
            let (vw, vh) = *state.viewport.lock().unwrap_or_else(|e| e.into_inner());
            let mut rects =
                layout::layout(&arena, root_id, vw, vh, FRAME_MAX_DEPTH, FRAME_MAX_RECTS);
            for r in &mut rects {
                r.provisional = true;
            }
            let _ = app.emit(
                "scan-frame",
                ScanFramePayload { frame_index, rects, width: vw, height: vh },
            );
            let _ = app.emit(
                "scan-progress",
                ScanProgress {
                    files: files.load(Ordering::Relaxed),
                    dirs: dirs.load(Ordering::Relaxed),
                    bytes: bytes.load(Ordering::Relaxed),
                    current: last_dir.clone(),
                },
            );
        }
    }

    // 大小已随入树增量聚合到各层祖先，无需再整体聚合

    let summary = ScanSummary {
        root_id,
        root_path: root_path.to_string(),
        total_size: arena[root_id as usize].size,
        files: files.load(Ordering::Relaxed),
        dirs: dirs.load(Ordering::Relaxed),
        errors: errors.load(Ordering::Relaxed),
        skipped: skipped.load(Ordering::Relaxed),
        duration_ms: started.elapsed().as_millis() as u64,
        cancelled: cancelled.load(Ordering::Relaxed),
    };

    if !summary.cancelled {
        let tree = Tree {
            arena: Arc::new(arena),
            root: root_id,
            root_path: root_path.to_string(),
        };
        *state.tree.lock().unwrap_or_else(|e| e.into_inner()) = Some(tree);
    }
    let _ = app.emit("scan-complete", summary);
}
