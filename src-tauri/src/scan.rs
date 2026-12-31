//! 并行目录扫描与树构建。
//!
//! 使用 jwalk 多线程遍历；junction / symlink 一律不进入（防止环形链接死循环）。
//! 每个条目通过 fs::symlink_metadata 分类，文件再取一次 metadata 拿大小——
//! 这是 MVP 的保守实现，极限速度可参考 WizTree 换成 NTFS MFT 解析。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::Emitter;

use crate::layout::{self, RectNode};
use crate::state::{
    Kind, Node, ScanProgress, ScanSummary, SessionScanState, Tree, FRAME_MAX_DEPTH, FRAME_MAX_RECTS,
};

/// 路径前缀比较，大小写不敏感（Windows 盘符/挂载点大小写任意）。
fn starts_with_ignore_case(path: &Path, prefix: &Path) -> bool {
    let p: Vec<_> = path.components().collect();
    let r: Vec<_> = prefix.components().collect();
    p.len() >= r.len()
        && p.iter().zip(&r).all(|(a, b)| {
            a.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
        })
}

/// 按路径前缀匹配所在卷（取最长匹配），返回可用空间快照。
fn disk_free_for(path: &Path) -> Option<u64> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .iter()
        .filter(|d| starts_with_ignore_case(path, d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
}

/// 同上，返回该卷已用空间（total - available），供 ETA 估算。
fn disk_used_for(path: &Path) -> Option<u64> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .iter()
        .filter(|d| starts_with_ignore_case(path, d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.total_space() - d.available_space())
}

/// 判断扫描根是否为卷根（挂载点本身）：决定是否创建可用空间伪节点。
fn is_volume_root(path: &Path) -> bool {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let norm = path
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_string();
    disks.iter().any(|d| {
        d.mount_point()
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .eq_ignore_ascii_case(&norm)
    })
}

/// 实时预览帧事件（scan-frame）：扫描进行中按当前预览根布局的浅层矩形。
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanFramePayload {
    pub session_id: String,
    pub root_id: u32,
    pub frame_index: u32,
    pub rects: Vec<RectNode>,
    pub width: f64,
    pub height: f64,
    /// 所在卷已用空间快照（ETA 估算分母）
    pub used_bytes: u64,
}

/// 从 `start` 节点自身起沿父链逐级累加大小（增量聚合）：
/// 实时预览帧与扫描完成后的最终大小由此保持一致。
/// 文件节点自身带着真实大小入树，因此调用方传入的是其**父目录**，
/// 否则文件自己的大小会被加两次（曾导致文件显示为真实值的 2 倍、占位偏大）。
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
fn ensure_dir(
    path: &Path,
    arena: &mut Vec<Node>,
    dir_index: &mut HashMap<PathBuf, u32>,
) -> (u32, bool) {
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
        pending: false,
    });
    dir_index.insert(path.to_path_buf(), id);
    if let Some(p) = parent {
        arena[p as usize].children.push(id);
    }
    (id, true)
}

/// 扫描开始时先读取根目录这一层，让一级条目立即整体出现（不必等遍历逐个扫到）：
/// 目录标记为「待扫描」（大小未知，布局时占位），文件直接取大小入树。
/// 目录遍历是深度优先的——扫完第一个一级目录的整棵子树才会轮到第二个，
/// 没有这一步，一级目录就会一个接一个地冒出来。
/// 返回已入树的文件路径，主循环再次遇到时跳过，避免重复入树与计数。
#[allow(clippy::too_many_arguments)]
fn prelist_root(
    root: &Path,
    root_id: u32,
    excludes: &[String],
    arena: &mut Vec<Node>,
    dir_index: &mut HashMap<PathBuf, u32>,
    files: &AtomicU64,
    bytes: &AtomicU64,
    errors: &AtomicU64,
    skipped: &AtomicU64,
) -> HashSet<PathBuf> {
    let mut listed_files = HashSet::new();
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(_) => {
            errors.fetch_add(1, Ordering::Relaxed);
            return listed_files;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => {
                errors.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        let path = entry.path();
        if is_excluded_under(&path, root, excludes) {
            continue;
        }
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            errors.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let ft = md.file_type();
        if ft.is_symlink() {
            skipped.fetch_add(1, Ordering::Relaxed);
        } else if ft.is_dir() {
            let (id, _) = ensure_dir(&path, arena, dir_index);
            arena[id as usize].pending = true;
        } else if ft.is_file() {
            // Windows 上目录项自带文件大小，无需再 stat 一次
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let id = arena.len() as u32;
            arena.push(Node {
                name: display_name(&path),
                parent: Some(root_id),
                kind: Kind::File,
                size,
                children: Vec::new(),
                pending: false,
            });
            arena[root_id as usize].children.push(id);
            add_size_to_ancestors(arena, root_id, size);
            listed_files.insert(path);
            files.fetch_add(1, Ordering::Relaxed);
            bytes.fetch_add(size, Ordering::Relaxed);
        }
    }
    listed_files
}

/// 无法读取的目录（权限不足等）转为「不可访问」节点：大小未知、不计入聚合，
/// 让不可访问区域随发现即时出现，而不必等扫描结束。该目录通常已在树中
/// （预列或遍历时建好），只改类型；找不到时在其父目录下补一个伪叶节点。
fn mark_unaccessible(
    path: Option<&Path>,
    root: &Path,
    arena: &mut Vec<Node>,
    dir_index: &mut HashMap<PathBuf, u32>,
) {
    let Some(path) = path else { return };
    if path == root {
        return;
    }
    if let Some(&id) = dir_index.get(path) {
        arena[id as usize].kind = Kind::Unaccessible;
        arena[id as usize].pending = false;
        return;
    }
    let Some(parent_path) = path.parent() else {
        return;
    };
    let (parent, _) = ensure_dir(parent_path, arena, dir_index);
    let id = arena.len() as u32;
    arena.push(Node {
        name: display_name(path),
        parent: Some(parent),
        kind: Kind::Unaccessible,
        size: 0,
        children: Vec::new(),
        pending: false,
    });
    arena[parent as usize].children.push(id);
}

/// 读目录时有个别条目读失败的父目录：在其下补「不可访问」伪叶节点（大小未知）。
/// 每次出帧前调用，使这些区域随发现即时显示。
fn flush_unaccessible(
    arena: &mut Vec<Node>,
    dir_index: &mut HashMap<PathBuf, u32>,
    failed_dirs: &StdMutex<HashSet<PathBuf>>,
) {
    let dirs: Vec<PathBuf> =
        std::mem::take(&mut *failed_dirs.lock().unwrap_or_else(|e| e.into_inner()))
            .into_iter()
            .collect();
    for p in dirs {
        let (parent, _) = ensure_dir(&p, arena, dir_index);
        let id = arena.len() as u32;
        arena.push(Node {
            name: "不可访问".into(),
            parent: Some(parent),
            kind: Kind::Unaccessible,
            size: 0,
            children: Vec::new(),
            pending: false,
        });
        arena[parent as usize].children.push(id);
    }
}

/// 扫描事件的接收端：GUI 把它转成 Tauri 事件，MCP 只更新内存状态。
/// 由扫描线程调用，也可能被其他线程共享（MCP 服务读取进度），因此要求 Send + Sync。
pub trait ScanSink: Send + Sync {
    /// 是否需要实时预览帧。MCP 只要最终的树与进度，不必每帧计算矩形。
    fn wants_frames(&self) -> bool {
        true
    }
    fn on_frame(&self, frame: &ScanFramePayload);
    fn on_progress(&self, progress: &ScanProgress);
    fn on_complete(&self, summary: &ScanSummary);
    fn on_error(&self, message: &str);
}

/// Tauri 实现：事件全局广播并携带 sessionId，前端各会话按标识过滤。
struct TauriSink<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> ScanSink for TauriSink<R> {
    fn on_frame(&self, frame: &ScanFramePayload) {
        let _ = self.app.emit("scan-frame", frame.clone());
    }
    fn on_progress(&self, progress: &ScanProgress) {
        let _ = self.app.emit("scan-progress", progress.clone());
    }
    fn on_complete(&self, summary: &ScanSummary) {
        let _ = self.app.emit("scan-complete", summary.clone());
    }
    fn on_error(&self, message: &str) {
        let _ = self.app.emit("scan-error", message.to_string());
    }
}

/// 实时帧的发送端：帧只在扫描线程内计算（arena 由扫描线程独占），
/// 这里集中读取视口、显示开关与预览根等共享设置，再交给 sink。
struct FrameSource<'a> {
    sink: &'a dyn ScanSink,
    session_id: &'a str,
    state: &'a SessionScanState,
    /// 所在卷已用空间快照：ETA 估算分母
    used_bytes: u64,
}

impl FrameSource<'_> {
    fn emit(
        &self,
        arena: &[Node],
        frame_index: u32,
        files: u64,
        dirs: u64,
        bytes: u64,
        current: &str,
    ) {
        if self.sink.wants_frames() {
            let (vw, vh) = *self
                .state
                .viewport
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // 预览根跟随前端导航：默认扫描根，可被 set_preview_root 切换
            let proot = *self
                .state
                .preview_root
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut rects = layout::layout(
                arena,
                proot,
                vw,
                vh,
                FRAME_MAX_DEPTH,
                FRAME_MAX_RECTS,
                self.state.show_free.load(Ordering::Relaxed),
                self.state.show_unaccessible.load(Ordering::Relaxed),
            );
            for r in &mut rects {
                r.provisional = true;
            }
            self.sink.on_frame(&ScanFramePayload {
                session_id: self.session_id.to_string(),
                root_id: proot,
                frame_index,
                rects,
                width: vw,
                height: vh,
                used_bytes: self.used_bytes,
            });
        }
        self.sink.on_progress(&ScanProgress {
            session_id: self.session_id.to_string(),
            files,
            dirs,
            bytes,
            used_bytes: self.used_bytes,
            current: current.to_string(),
        });
    }
}

/// 取走「请求补帧」标志（导航 / 显示开关变化时由命令置位）。
fn take_frame_request(state: &SessionScanState) -> bool {
    state.frame_request.swap(false, Ordering::Relaxed)
}

fn display_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

/// 规范化单个路径分量：去盘符冒号、转小写。
fn normalize_component(comp: &str) -> String {
    comp.trim_end_matches(':').to_lowercase()
}

/// 路径的规范化小写分量序列。
fn path_components_lower(path: &Path) -> Vec<String> {
    path.components()
        .map(|c| normalize_component(&c.as_os_str().to_string_lossy()))
        .filter(|c| !c.is_empty())
        .collect()
}

/// 命中排除规则，且只匹配扫描根之下的条目：扫描根自身及其祖先目录名不参与匹配。
/// 名称规则匹配根下任意一级名称；带分隔符 / 盘符的规则按相对扫描根的路径前缀匹配。
fn is_excluded_under(path: &Path, root: &Path, excludes: &[String]) -> bool {
    if excludes.is_empty() {
        return false;
    }
    let path_comps = path_components_lower(path);
    let root_comps = path_components_lower(root);
    let rel: &[String] = if root_comps.is_empty() {
        // 未提供扫描根：沿用整条路径匹配（兼容旧调用）
        &path_comps[..]
    } else {
        if path_comps.len() <= root_comps.len() || !path_comps.starts_with(&root_comps) {
            return false;
        }
        &path_comps[root_comps.len()..]
    };
    let path_str = path.to_string_lossy().to_lowercase();
    let root_str = root.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    excludes.iter().any(|raw| {
        let pat = raw.trim().trim_end_matches(['\\', '/']).to_lowercase();
        if pat.is_empty() {
            return false;
        }
        if pat.contains('\\') || pat.contains('/') || pat.contains(':') {
            if root_comps.is_empty() {
                return path_str == pat
                    || path_str.starts_with(&format!("{pat}\\"))
                    || path_str.starts_with(&format!("{pat}/"));
            }
            let rest = if !root_str.is_empty() && pat.starts_with(&root_str) {
                &pat[root_str.len()..]
            } else {
                pat.as_str()
            };
            let pat_comps: Vec<String> = rest
                .split(['\\', '/'])
                .map(normalize_component)
                .filter(|c| !c.is_empty())
                .collect();
            rel.starts_with(&pat_comps)
        } else {
            let name = normalize_component(&pat);
            rel.iter().any(|c| *c == name)
        }
    })
}

/// 兼容旧调用：不限定扫描根（整条路径参与匹配）。仅供测试与旧语义回归使用。
#[cfg(test)]
fn is_excluded(path: &Path, excludes: &[String]) -> bool {
    is_excluded_under(path, Path::new(""), excludes)
}

/// 扫描入口（运行在独立线程）。泛型化运行时以便集成测试使用 mock 运行时；
/// 事件全局广播并携带 sessionId，前端各会话按标识过滤。
pub fn run_scan<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    session_id: String,
    state: Arc<SessionScanState>,
    root_path: String,
) {
    run_scan_with_sink(session_id, state, root_path, Arc::new(TauriSink { app }));
}

/// 与界面无关的扫描入口：事件交给 `sink`，供 MCP 等无 Tauri 的场景复用。
pub fn run_scan_with_sink(
    session_id: String,
    state: Arc<SessionScanState>,
    root_path: String,
    sink: Arc<dyn ScanSink>,
) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        scan_inner(sink.as_ref(), &session_id, &state, &root_path)
    }));
    if let Err(p) = result {
        // scan_inner 异常退出：复位标志并通知接收端（正常路径由 scan_inner 自行复位）
        state.scanning.store(false, Ordering::SeqCst);
        state.paused.store(false, Ordering::SeqCst);
        let msg = if let Some(s) = p.downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = p.downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic".to_string()
        };
        sink.on_error(&format!("扫描线程异常退出：{msg}"));
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;
    use tauri::Listener;

    /// 等待出现满足条件的帧（最多 timeout 秒），返回该帧；超时返回 None。
    fn wait_for_frame(
        frames: &StdMutex<Vec<ScanFramePayload>>,
        timeout: u64,
        ok: impl Fn(&ScanFramePayload) -> bool,
    ) -> Option<ScanFramePayload> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
        loop {
            let hit = frames.lock().unwrap().iter().rev().find(|f| ok(f)).cloned();
            if hit.is_some() {
                return hit;
            }
            if std::time::Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// 端到端管线：真实扫描线程 → 增量聚合 → 实时预览帧 → 完成事件。
    #[test]
    fn scan_pipeline_emits_frames_and_summary() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();

        // 临时 fixture：根目录 + 3 个子目录 × 40 个文件
        let root = std::env::temp_dir().join("disk-sniffer-test-fixture");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for d in 0..3u32 {
            let dir = root.join(format!("dir_{d}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..40u32 {
                std::fs::write(
                    dir.join(format!("f_{d}_{f}.txt")),
                    vec![0u8; (f as usize + 1) * 100],
                )
                .unwrap();
            }
        }

        let frames: Arc<StdMutex<Vec<ScanFramePayload>>> = Arc::new(StdMutex::new(Vec::new()));
        let summaries: Arc<StdMutex<Vec<ScanSummary>>> = Arc::new(StdMutex::new(Vec::new()));
        let fr = frames.clone();
        let sm = summaries.clone();
        handle.listen_any("scan-frame", move |ev| {
            if let Ok(p) = serde_json::from_str::<ScanFramePayload>(ev.payload()) {
                fr.lock().unwrap().push(p);
            }
        });
        handle.listen_any("scan-complete", move |ev| {
            if let Ok(s) = serde_json::from_str::<ScanSummary>(ev.payload()) {
                sm.lock().unwrap().push(s);
            }
        });

        let st = Arc::new(SessionScanState::new());
        st.frame_interval_ms.store(0, Ordering::SeqCst);
        run_scan(
            handle.clone(),
            "test".into(),
            st.clone(),
            root.to_string_lossy().into_owned(),
        );

        // 完成事件：目录 4（根 + 3 子目录）、文件 120、总大小 246,000 字节
        let s = summaries.lock().unwrap();
        assert_eq!(s.len(), 1, "scan-complete 应恰好发出一次");
        assert_eq!(s[0].files, 120);
        assert_eq!(s[0].dirs, 4);
        assert_eq!(s[0].total_size, 246_000);
        assert!(!s[0].cancelled);

        // 预览帧：至少一帧，全部 provisional，首个矩形为根，大小不超过最终值
        let f = frames.lock().unwrap();
        assert!(!f.is_empty(), "应至少推送一帧实时预览");
        let last = f.last().unwrap();
        assert!(!last.rects.is_empty());
        assert!(last.rects.iter().all(|r| r.provisional));
        assert_eq!(last.rects[0].id, s[0].root_id);
        assert!(f.iter().all(|fr| fr.rects[0].size <= s[0].total_size));

        // 第一帧在预列一级目录后立即发出：三个一级目录全部出现，
        // 均标记为待扫描且面积相等（不必等遍历逐个扫到）
        let first = &f[0];
        let top: Vec<&RectNode> = first.rects.iter().filter(|r| r.depth == 1).collect();
        assert_eq!(top.len(), 3, "首帧应包含全部一级目录");
        assert!(top.iter().all(|r| r.pending), "首帧的一级目录应全部待扫描");
        let areas: Vec<f64> = top.iter().map(|r| r.w * r.h).collect();
        assert!(
            areas.iter().all(|a| (a - areas[0]).abs() / areas[0] < 0.05),
            "首帧一级目录应等大: {areas:?}"
        );

        // 树已发布，且与汇总一致；临时目录非卷根 → 不应有可用空间伪节点
        let tree = st
            .tree
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap();
        assert_eq!(tree.arena[tree.root as usize].size, s[0].total_size);
        assert!(
            tree.arena.iter().all(|n| !n.pending),
            "扫描完成后不应残留待扫描标记"
        );
        assert_eq!(
            tree.arena.iter().filter(|n| n.kind == Kind::Free).count(),
            0,
            "非卷根扫描不应有可用空间伪节点"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 暂停语义：暂停态下扫描不得结束，恢复后正常完成。
    #[test]
    fn pause_blocks_scan_until_resumed() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();

        let root = std::env::temp_dir().join("disk-sniffer-pause-fixture");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for d in 0..2u32 {
            let dir = root.join(format!("dir_{d}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..3000u32 {
                std::fs::write(dir.join(format!("f_{f}.txt")), vec![0u8; 8]).unwrap();
            }
        }

        let summaries: Arc<StdMutex<Vec<ScanSummary>>> = Arc::new(StdMutex::new(Vec::new()));
        let sm = summaries.clone();
        handle.listen_any("scan-complete", move |ev| {
            if let Ok(s) = serde_json::from_str::<ScanSummary>(ev.payload()) {
                sm.lock().unwrap().push(s);
            }
        });

        let st = Arc::new(SessionScanState::new());
        st.scanning.store(true, Ordering::SeqCst); // 模拟 start_scan 已置位
        st.paused.store(true, Ordering::SeqCst); // 直接以暂停态启动

        let h = handle.clone();
        let st2 = st.clone();
        let path = root.to_string_lossy().into_owned();
        let t = std::thread::spawn(move || run_scan(h, "test".into(), st2, path));

        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(st.scanning.load(Ordering::SeqCst), "暂停态下扫描不应结束");

        st.paused.store(false, Ordering::SeqCst);
        t.join().unwrap();
        assert!(!st.scanning.load(Ordering::SeqCst));
        let s = summaries.lock().unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].files, 6000);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 取消后扫描线程应及时退出、状态复位，且可立即重新扫描（用户报障路径）。
    #[test]
    fn cancel_resets_scan_state_promptly() {
        use std::sync::mpsc;

        let app = tauri::test::mock_app();
        let handle = app.handle().clone();

        let root = std::env::temp_dir().join("disk-sniffer-cancel-fixture");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for d in 0..2u32 {
            let dir = root.join(format!("dir_{d}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..300u32 {
                std::fs::write(dir.join(format!("f_{f}.txt")), vec![0u8; 4]).unwrap();
            }
        }

        let summaries: Arc<StdMutex<Vec<ScanSummary>>> = Arc::new(StdMutex::new(Vec::new()));
        let sm = summaries.clone();
        let st = Arc::new(SessionScanState::new());
        st.frame_interval_ms.store(0, Ordering::SeqCst); // 每条目出一帧：首帧即「扫描进行中」信号
        st.scanning.store(true, Ordering::SeqCst); // 模拟 start_scan 已置位

        // 记录 complete 事件到达时刻的 scanning 标志（用户报障的竞态位置）
        let flag_at_complete: Arc<StdMutex<Option<bool>>> = Arc::new(StdMutex::new(None));
        let fc = flag_at_complete.clone();
        let st_for_listener = st.clone();
        handle.listen_any("scan-complete", move |ev| {
            fc.lock()
                .unwrap()
                .replace(st_for_listener.scanning.load(Ordering::SeqCst));
            if let Ok(s) = serde_json::from_str::<ScanSummary>(ev.payload()) {
                sm.lock().unwrap().push(s);
            }
        });
        let (frame_tx, frame_rx) = mpsc::channel::<()>();
        handle.listen_any("scan-frame", move |_ev| {
            let _ = frame_tx.send(());
        });

        let (tx, rx) = mpsc::channel();
        let h = handle.clone();
        let st2 = st.clone();
        let path = root.to_string_lossy().into_owned();
        let t = std::thread::spawn(move || {
            run_scan(h, "test".into(), st2, path);
            tx.send(()).unwrap();
        });

        // 等首帧出现，确认扫描确实在进行中，立即取消（必定落在扫描中途）
        frame_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("扫描应产生实时预览帧");
        st.cancel.store(true, Ordering::SeqCst);

        match rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(()) => {}
            Err(_) => panic!("取消后扫描线程 5 秒内未退出，疑似挂起"),
        }
        t.join().unwrap();
        assert!(!st.scanning.load(Ordering::SeqCst), "scanning 应复位");
        assert_eq!(summaries.lock().unwrap().len(), 1);
        assert!(summaries.lock().unwrap()[0].cancelled);
        assert!(summaries.lock().unwrap()[0].files < 600);
        // 关键断言：complete 事件到达时标志必须已复位（否则前端翻回扫描按钮
        // 后立即重扫会被误拒）
        assert_eq!(
            *flag_at_complete.lock().unwrap(),
            Some(false),
            "complete 到达时 scanning 必须已复位"
        );

        // 用户视角：取消后立即重新扫描（同一窗口状态）应成功且完整
        st.cancel.store(false, Ordering::SeqCst);
        st.scanning.store(true, Ordering::SeqCst);
        run_scan(
            handle.clone(),
            "test".into(),
            st.clone(),
            root.to_string_lossy().into_owned(),
        );
        assert!(!st.scanning.load(Ordering::SeqCst));
        assert_eq!(summaries.lock().unwrap().len(), 2);
        assert!(!summaries.lock().unwrap()[1].cancelled);
        assert_eq!(summaries.lock().unwrap()[1].files, 600);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 预览根跟随导航：切换 preview_root 后，帧按该子树布局。
    #[test]
    fn preview_root_follows_navigation() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();

        let root = std::env::temp_dir().join("disk-sniffer-preview-fixture");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for d in 0..2u32 {
            let dir = root.join(format!("dir_{d}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..300u32 {
                std::fs::write(dir.join(format!("f_{f}.txt")), vec![0u8; 4]).unwrap();
            }
        }

        let frames: Arc<StdMutex<Vec<ScanFramePayload>>> = Arc::new(StdMutex::new(Vec::new()));
        let fr = frames.clone();
        handle.listen_any("scan-frame", move |ev| {
            if let Ok(p) = serde_json::from_str::<ScanFramePayload>(ev.payload()) {
                fr.lock().unwrap().push(p);
            }
        });

        let st = Arc::new(SessionScanState::new());
        st.frame_interval_ms.store(0, Ordering::SeqCst);
        st.scanning.store(true, Ordering::SeqCst);

        let h = handle.clone();
        let st2 = st.clone();
        let path = root.to_string_lossy().into_owned();
        let t = std::thread::spawn(move || run_scan(h, "test".into(), st2, path));

        // 等待第一帧（预览根 = 扫描根 0）
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let last = frames.lock().unwrap().last().cloned();
            match last {
                Some(f) if f.root_id == 0 && !f.rects.is_empty() => break,
                _ if std::time::Instant::now() > deadline => {
                    panic!("5 秒内未收到预览帧")
                }
                _ => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }

        // 模拟导航：切换预览根到子目录 dir_0（id = 1）
        *st.preview_root.lock().unwrap() = 1;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let last = frames.lock().unwrap().last().cloned();
            match last {
                Some(f) if f.root_id == 1 && !f.rects.is_empty() => break,
                _ if std::time::Instant::now() > deadline => {
                    panic!("切换预览根后未收到新帧")
                }
                _ => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        let last = frames.lock().unwrap().last().unwrap().clone();
        assert_eq!(last.rects[0].id, 1, "帧应以切换后的子树为根");

        st.cancel.store(true, Ordering::SeqCst);
        t.join().unwrap();
        assert!(!st.scanning.load(Ordering::SeqCst));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 用户报障：暂停后「上一级/下一级」与显示开关没有反应。暂停期间扫描线程不出
    /// 周期帧，导航/开关变化时必须按请求（frame_request）补帧。
    #[test]
    fn paused_scan_emits_frames_on_request() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();

        let root = std::env::temp_dir().join("disk-sniffer-paused-nav-fixture");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for d in 0..2u32 {
            let dir = root.join(format!("dir_{d}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..100u32 {
                std::fs::write(dir.join(format!("f_{f}.txt")), vec![0u8; 16]).unwrap();
            }
        }

        let frames: Arc<StdMutex<Vec<ScanFramePayload>>> = Arc::new(StdMutex::new(Vec::new()));
        let fr = frames.clone();
        handle.listen_any("scan-frame", move |ev| {
            if let Ok(p) = serde_json::from_str::<ScanFramePayload>(ev.payload()) {
                fr.lock().unwrap().push(p);
            }
        });
        let summaries: Arc<StdMutex<Vec<ScanSummary>>> = Arc::new(StdMutex::new(Vec::new()));
        let sm = summaries.clone();
        handle.listen_any("scan-complete", move |ev| {
            if let Ok(s) = serde_json::from_str::<ScanSummary>(ev.payload()) {
                sm.lock().unwrap().push(s);
            }
        });

        let st = Arc::new(SessionScanState::new());
        st.frame_interval_ms.store(0, Ordering::SeqCst);
        st.scanning.store(true, Ordering::SeqCst);
        st.paused.store(true, Ordering::SeqCst); // 直接以暂停态启动

        let h = handle.clone();
        let st2 = st.clone();
        let path = root.to_string_lossy().into_owned();
        let t = std::thread::spawn(move || run_scan(h, "test".into(), st2, path));

        // 首帧（预列一级目录）即使在暂停态也会立即发出：根为 0，一级目录全部待扫描
        let first = wait_for_frame(&frames, 5, |f| f.root_id == 0 && f.rects.len() >= 3)
            .expect("暂停态下也应立即收到预列一级目录的首帧");
        let top: Vec<&RectNode> = first.rects.iter().filter(|r| r.depth == 1).collect();
        assert_eq!(top.len(), 2);
        assert!(top.iter().all(|r| r.pending));
        let dir0 = top.iter().find(|r| r.name == "dir_0").unwrap().id;

        // 仍然暂停：没有周期帧，也不会结束
        let n = frames.lock().unwrap().len();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(frames.lock().unwrap().len(), n, "暂停期间不应有周期帧");
        assert!(st.scanning.load(Ordering::SeqCst));

        // 模拟「进入下一级」：set_preview_root 的逻辑 = 切换预览根 + 请求补帧
        *st.preview_root.lock().unwrap() = dir0;
        st.frame_request.store(true, Ordering::SeqCst);
        let f = wait_for_frame(&frames, 2, |f| f.root_id == dir0)
            .expect("暂停中切换预览根后应按请求补帧");
        assert_eq!(f.rects[0].id, dir0, "补帧应以切换后的子树为根");
        assert!(st.paused.load(Ordering::SeqCst) && st.scanning.load(Ordering::SeqCst));

        // 模拟「返回上一级」+ 显示开关：同样按请求补帧（以帧数增加为准，旧帧根也是 0）
        let n = frames.lock().unwrap().len();
        *st.preview_root.lock().unwrap() = 0;
        st.show_unaccessible.store(true, Ordering::SeqCst);
        st.frame_request.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while frames.lock().unwrap().len() <= n {
            assert!(
                std::time::Instant::now() < deadline,
                "暂停中切换显示开关后应按请求补帧"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(frames.lock().unwrap().last().unwrap().root_id, 0);

        // 恢复后正常完成
        st.paused.store(false, Ordering::SeqCst);
        t.join().unwrap();
        assert!(!st.scanning.load(Ordering::SeqCst));
        assert_eq!(summaries.lock().unwrap().len(), 1);
        assert_eq!(summaries.lock().unwrap()[0].files, 200);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 扫描开始时预列的一级文件不能重复入树或重复计数。
    #[test]
    fn root_level_files_counted_once() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();

        let root = std::env::temp_dir().join("disk-sniffer-prelist-fixture");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for f in 0..5u32 {
            std::fs::write(root.join(format!("top_{f}.bin")), vec![0u8; 1000]).unwrap();
        }
        std::fs::create_dir_all(root.join("sub")).unwrap();
        for f in 0..4u32 {
            std::fs::write(root.join("sub").join(format!("s_{f}.bin")), vec![0u8; 500]).unwrap();
        }

        let frames: Arc<StdMutex<Vec<ScanFramePayload>>> = Arc::new(StdMutex::new(Vec::new()));
        let fr = frames.clone();
        handle.listen_any("scan-frame", move |ev| {
            if let Ok(p) = serde_json::from_str::<ScanFramePayload>(ev.payload()) {
                fr.lock().unwrap().push(p);
            }
        });
        let summaries: Arc<StdMutex<Vec<ScanSummary>>> = Arc::new(StdMutex::new(Vec::new()));
        let sm = summaries.clone();
        handle.listen_any("scan-complete", move |ev| {
            if let Ok(s) = serde_json::from_str::<ScanSummary>(ev.payload()) {
                sm.lock().unwrap().push(s);
            }
        });

        let st = Arc::new(SessionScanState::new());
        st.frame_interval_ms.store(0, Ordering::SeqCst);
        run_scan(
            handle,
            "test".into(),
            st.clone(),
            root.to_string_lossy().into_owned(),
        );

        let s = summaries.lock().unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].files, 9, "一级文件 5 + 子目录文件 4，预列不得重复计数");
        assert_eq!(s[0].dirs, 2, "根 + 1 个子目录");
        assert_eq!(s[0].total_size, 5 * 1000 + 4 * 500);

        // 首帧：一级文件带真实大小（不得翻倍），子目录待扫描
        let f = frames.lock().unwrap();
        let top: Vec<&RectNode> = f[0].rects.iter().filter(|r| r.depth == 1).collect();
        assert_eq!(top.len(), 6);
        assert_eq!(top.iter().filter(|r| r.pending).count(), 1);
        assert!(top.iter().filter(|r| !r.pending).all(|r| r.size == 1000));

        // 最终树：根的直接子节点恰好 6 个，无重复；每个文件节点都是真实大小
        let tree = st
            .tree
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap();
        assert_eq!(tree.arena[tree.root as usize].children.len(), 6);
        let file_sizes: Vec<u64> = tree
            .arena
            .iter()
            .filter(|n| n.kind == Kind::File)
            .map(|n| n.size)
            .collect();
        assert_eq!(file_sizes.len(), 9);
        assert_eq!(file_sizes.iter().filter(|&&s| s == 1000).count(), 5);
        assert_eq!(file_sizes.iter().filter(|&&s| s == 500).count(), 4);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 用户报障序列：扫描中点暂停 → 点取消（此时线程阻塞在暂停等待中）→
    /// 立即点扫描。取消命令会等待线程退出（≤3s），随后必须可以立即重扫。
    #[test]
    fn pause_then_cancel_then_rescan_works() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();

        let root = std::env::temp_dir().join("disk-sniffer-pause-cancel-fixture");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for d in 0..2u32 {
            let dir = root.join(format!("dir_{d}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..3000u32 {
                std::fs::write(dir.join(format!("f_{f}.txt")), vec![0u8; 4]).unwrap();
            }
        }

        let summaries: Arc<StdMutex<Vec<ScanSummary>>> = Arc::new(StdMutex::new(Vec::new()));
        let sm = summaries.clone();
        handle.listen_any("scan-complete", move |ev| {
            if let Ok(s) = serde_json::from_str::<ScanSummary>(ev.payload()) {
                sm.lock().unwrap().push(s);
            }
        });

        let st = Arc::new(SessionScanState::new());
        st.scanning.store(true, Ordering::SeqCst); // 模拟 start_scan 已置位

        let h = handle.clone();
        let st2 = st.clone();
        let path = root.to_string_lossy().into_owned();
        let t = std::thread::spawn(move || run_scan(h, "test".into(), st2, path));

        // 扫描进行中，用户点 ⏸ 暂停
        std::thread::sleep(std::time::Duration::from_millis(150));
        st.paused.store(true, Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(100));

        // 用户点 ⏹ 取消：cancel_scan 的逻辑 = 置位 + 轮询等待退出（≤3s）
        st.cancel.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while st.scanning.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "取消后 3 秒内扫描线程未退出（挂起复现）"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        // 用户点 🔄 扫描：立即重扫（同一窗口状态）
        st.cancel.store(false, Ordering::SeqCst);
        st.scanning.store(true, Ordering::SeqCst);
        run_scan(
            handle.clone(),
            "test".into(),
            st.clone(),
            root.to_string_lossy().into_owned(),
        );
        assert!(!st.scanning.load(Ordering::SeqCst));
        assert_eq!(summaries.lock().unwrap().len(), 2);

        t.join().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 排除规则：命中的目录不计数、不进入树，其余照常。
    #[test]
    fn excluded_entries_are_skipped() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();
        let root = std::env::temp_dir().join("disk-sniffer-exclude-fixture");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("keep-dir")).unwrap();
        std::fs::create_dir_all(root.join("skip-me").join("sub")).unwrap();
        std::fs::write(root.join("keep.bin"), vec![0u8; 1000]).unwrap();
        std::fs::write(root.join("keep-dir").join("c.bin"), vec![0u8; 500]).unwrap();
        std::fs::write(root.join("skip-me").join("a.bin"), vec![0u8; 2000]).unwrap();
        std::fs::write(
            root.join("skip-me").join("sub").join("b.bin"),
            vec![0u8; 3000],
        )
        .unwrap();

        let summaries: Arc<StdMutex<Vec<ScanSummary>>> = Arc::new(StdMutex::new(Vec::new()));
        let sm = summaries.clone();
        handle.listen_any("scan-complete", move |ev| {
            if let Ok(s) = serde_json::from_str::<ScanSummary>(ev.payload()) {
                sm.lock().unwrap().push(s);
            }
        });

        let st = Arc::new(SessionScanState::new());
        st.frame_interval_ms.store(0, Ordering::SeqCst);
        *st.excludes.lock().unwrap() = vec!["skip-me".into()];
        run_scan(
            handle,
            "test".into(),
            st.clone(),
            root.to_string_lossy().into_owned(),
        );

        let s = summaries.lock().unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].files, 2, "只应统计未排除的文件");
        assert_eq!(s[0].total_size, 1500);
        let tree = st
            .tree
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap();
        assert!(
            tree.arena.iter().all(|n| n.name != "skip-me"),
            "排除的目录不应进入树"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 排除规则按名称（任意层级）或路径前缀匹配，大小写不敏感。
    #[test]
    fn exclusion_matches_names_and_prefixes() {
        let ex = vec!["node_modules".to_string(), "D:\\Backup".to_string()];
        assert!(is_excluded(Path::new("C:\\a\\node_modules"), &ex));
        assert!(is_excluded(Path::new("C:\\a\\Node_Modules\\x"), &ex));
        assert!(is_excluded(Path::new("D:\\backup\\2026"), &ex));
        assert!(!is_excluded(Path::new("D:\\backup-old"), &ex));
        assert!(!is_excluded(Path::new("C:\\a\\src"), &ex));
        assert!(!is_excluded(Path::new("C:\\a"), &[]));
    }

    /// 多会话隔离：两个会话并行扫描互不串扰（事件携带 sessionId）。
    #[test]
    fn two_windows_scan_independently() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();

        let mk = |name: &str, dirs: u32, files_per: u32| {
            let root = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            for d in 0..dirs {
                let dir = root.join(format!("dir_{d}"));
                std::fs::create_dir_all(&dir).unwrap();
                for f in 0..files_per {
                    std::fs::write(dir.join(format!("f_{f}.txt")), vec![0u8; 4]).unwrap();
                }
            }
            root
        };
        let root_a = mk("disk-sniffer-win-a", 1, 40);
        let root_b = mk("disk-sniffer-win-b", 1, 80);

        let summaries: Arc<StdMutex<Vec<ScanSummary>>> = Arc::new(StdMutex::new(Vec::new()));
        let sm = summaries.clone();
        handle.listen_any("scan-complete", move |ev| {
            if let Ok(s) = serde_json::from_str::<ScanSummary>(ev.payload()) {
                sm.lock().unwrap().push(s);
            }
        });

        let sa = Arc::new(SessionScanState::new());
        let sb = Arc::new(SessionScanState::new());
        let h1 = handle.clone();
        let h2 = handle.clone();
        let pa = root_a.to_string_lossy().into_owned();
        let pb = root_b.to_string_lossy().into_owned();
        let t1 = std::thread::spawn(move || run_scan(h1, "win-a".into(), sa, pa));
        let t2 = std::thread::spawn(move || run_scan(h2, "win-b".into(), sb, pb));
        t1.join().unwrap();
        t2.join().unwrap();

        let evs = summaries.lock().unwrap();
        assert_eq!(evs.len(), 2, "两次扫描各发出一次完成事件");
        let a: Vec<_> = evs.iter().filter(|s| s.session_id == "win-a").collect();
        let b: Vec<_> = evs.iter().filter(|s| s.session_id == "win-b").collect();
        assert_eq!(a.len(), 1, "win-a 应恰好收到一次完成事件");
        assert_eq!(b.len(), 1, "win-b 应恰好收到一次完成事件");
        assert_eq!(a[0].files, 40);
        assert_eq!(b[0].files, 80);

        let _ = std::fs::remove_dir_all(&root_a);
        let _ = std::fs::remove_dir_all(&root_b);
    }

    struct CollectSink {
        summary: StdMutex<Option<ScanSummary>>,
    }

    impl ScanSink for CollectSink {
        fn wants_frames(&self) -> bool {
            false
        }
        fn on_frame(&self, _frame: &ScanFramePayload) {}
        fn on_progress(&self, _progress: &ScanProgress) {}
        fn on_complete(&self, summary: &ScanSummary) {
            *self.summary.lock().unwrap() = Some(summary.clone());
        }
        fn on_error(&self, message: &str) {
            panic!("扫描失败：{message}");
        }
    }

    /// 以 Walk 引擎同步跑一次扫描，返回摘要与树（不依赖 Tauri 事件）。
    fn walk_collect(root: &Path, excludes: &[String]) -> (ScanSummary, Tree) {
        let st = Arc::new(SessionScanState::new());
        *st.engine.lock().unwrap() = crate::state::ScanEngine::Walk;
        *st.excludes.lock().unwrap() = excludes.to_vec();
        let sink = Arc::new(CollectSink { summary: StdMutex::new(None) });
        let dyn_sink: Arc<dyn ScanSink> = sink.clone();
        run_scan_with_sink(
            "audit".into(),
            st.clone(),
            root.to_string_lossy().into_owned(),
            dyn_sink,
        );
        let summary = sink.summary.lock().unwrap().clone().expect("应收到完成事件");
        let tree = st.tree.lock().unwrap().clone().expect("应发布树");
        (summary, tree)
    }

    /// 回归（D6）：排除规则只匹配扫描根之下的条目——扫描根自身与祖先目录名不参与匹配。
    #[test]
    fn audit_excludes_do_not_match_scan_root_or_ancestors() {
        let base = std::env::temp_dir().join("disk-sniffer-audit-d6");
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("unique-parent").join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.bin"), vec![0u8; 10]).unwrap();

        for rule in ["unique-parent", "proj"] {
            let (summary, _tree) = walk_collect(&root, &[rule.to_string()]);
            assert_eq!(summary.files, 1, "扫描根/祖先名 {rule} 不应排除条目");
            assert_eq!(summary.total_size, 10);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 回归（D7）：卷/挂载点比较必须大小写不敏感（Windows 盘符大小写任意）。
    #[cfg(windows)]
    #[test]
    fn audit_volume_root_comparison_is_case_insensitive() {
        let cwd = std::env::current_dir().unwrap();
        let comp = cwd.components().next().expect("应有盘符前缀");
        let drive = comp.as_os_str().to_string_lossy().into_owned(); // 如 "D:"
        let up = format!("{drive}\\");
        let lo = up.to_lowercase();
        assert!(is_volume_root(Path::new(&up)), "{up} 应为卷根");
        assert!(is_volume_root(Path::new(&lo)), "小写 {lo} 也应识别为卷根");
        assert!(disk_free_for(Path::new(&lo)).is_some(), "小写卷根应能取到可用空间");
        assert!(disk_used_for(Path::new(&up)).is_some(), "大写卷根应能取到已用空间");
        if Path::new("C:\\").exists() {
            assert!(is_volume_root(Path::new("c:\\")), "小写 c:\\ 应为卷根");
        }
    }
}

fn scan_inner(
    sink: &dyn ScanSink,
    session_id: &str,
    state: &Arc<SessionScanState>,
    root_path: &str,
) {
    let started = Instant::now();
    let files = AtomicU64::new(0);
    let dirs = AtomicU64::new(0);
    let bytes = AtomicU64::new(0);
    let errors = AtomicU64::new(0);
    let skipped = AtomicU64::new(0);
    let cancelled = AtomicBool::new(false);

    let root = PathBuf::from(root_path);
    // 排除规则在本轮扫描内固定（开始扫描前由命令写入会话状态）
    let excludes: Arc<Vec<String>> = Arc::new(
        state
            .excludes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
    );

    // 卷根优先尝试 MFT 秒扫（引擎为「自动」或「MFT」时）；任何失败都自动回退到下面的遍历
    #[cfg(windows)]
    {
        let engine = *state.engine.lock().unwrap_or_else(|e| e.into_inner());
        if engine != crate::state::ScanEngine::Walk && is_volume_root(&root) {
            // MFT 解析期间按块汇报进度：界面立即进入「扫描中」并显示文件/目录计数
            let used = disk_used_for(&root).unwrap_or(0);
            let mut last = Instant::now() - Duration::from_secs(1);
            let mut progress = |files: u64, dirs: u64, bytes: u64| {
                if last.elapsed() >= Duration::from_millis(200) {
                    last = Instant::now();
                    sink.on_progress(&ScanProgress {
                        session_id: session_id.to_string(),
                        files,
                        dirs,
                        bytes,
                        used_bytes: used,
                        current: format!("MFT 直读 {root_path}"),
                    });
                }
            };
            if let Some(mut t) =
                crate::mft::scan_volume(&root, &display_name(&root), &excludes, &mut progress)
            {
                // 可用空间伪节点：与遍历路径一致，不参与大小聚合
                if let Some(free) = disk_free_for(&root) {
                    let id = t.arena.len() as u32;
                    t.arena.push(Node {
                        name: "可用空间".into(),
                        parent: Some(t.root),
                        kind: Kind::Free,
                        size: free,
                        children: Vec::new(),
                        pending: false,
                    });
                    t.arena[t.root as usize].children.push(id);
                }
                *state.preview_root.lock().unwrap_or_else(|e| e.into_inner()) = t.root;
                finish_scan(
                    sink, session_id, state, root_path, started, t.arena, t.root, t.files, t.dirs,
                    t.errors, 0, false,
                );
                return;
            }
        }
    }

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
        pending: false,
    });
    dir_index.insert(root.clone(), root_id);

    // 可用空间伪节点：仅扫描整个卷（路径 == 挂载点）时创建，不参与大小聚合
    if is_volume_root(&root) {
        if let Some(free) = disk_free_for(&root) {
            let id = arena.len() as u32;
            arena.push(Node {
                name: "可用空间".into(),
                parent: Some(root_id),
                kind: Kind::Free,
                size: free,
                children: Vec::new(),
                pending: false,
            });
            arena[root_id as usize].children.push(id);
        }
    }

    // 预览根初始化为扫描根（前端导航时可通过 set_preview_root 切换）
    *state.preview_root.lock().unwrap_or_else(|e| e.into_inner()) = root_id;

    // 所在卷已用空间快照：ETA 估算分母
    let used_bytes = disk_used_for(&root).unwrap_or(0);

    let mut last_emit = Instant::now();
    let mut last_dir = root_path.to_string();
    let src = FrameSource {
        sink,
        session_id,
        state,
        used_bytes,
    };

    // 读目录时有个别条目读失败的父目录集合，出帧前补「不可访问」伪叶节点
    let failed_dirs: Arc<StdMutex<HashSet<PathBuf>>> = Arc::new(StdMutex::new(HashSet::new()));
    let fd = failed_dirs.clone();
    let ex = excludes.clone();
<<<<<<< HEAD
    let walk =
        jwalk::WalkDir::new(&root).process_read_dir(move |_depth, path, _state, children| {
            // junction / symlink 不深入，避免环形目录（Windows 旧版兼容 junction）导致死循环；
            // 命中排除规则的条目不计数也不深入；读失败的条目丢弃并登记其父目录
            children.retain(|e| match e {
                Ok(de) => !de.file_type().is_symlink() && !is_excluded(&de.path(), &ex),
                Err(_) => {
                    if let Ok(mut set) = fd.lock() {
                        set.insert(path.to_path_buf());
                    }
                    false
=======
    let root_for_ex = root.clone();
    let walk = jwalk::WalkDir::new(&root).process_read_dir(move |_depth, path, _state, children| {
        // junction / symlink 不深入，避免环形目录（Windows 旧版兼容 junction）导致死循环；
        // 命中排除规则的条目不计数也不深入；读失败的条目丢弃并登记其父目录
        children.retain(|e| match e {
            Ok(de) => {
                !de.file_type().is_symlink() && !is_excluded_under(&de.path(), &root_for_ex, &ex)
            }
            Err(_) => {
                if let Ok(mut set) = fd.lock() {
                    set.insert(path.to_path_buf());
>>>>>>> b9ff5e6 (fix(audit): minimal fixes for D1-D12 (mft bounds/sparse/parent, layout cap, scan excludes/case, preview root validation, mcp traversal/eviction/status))
                }
            });
        });

    // 先预列一级条目并立即出第一帧：扫描一开始就能看到全部一级目录
    let mut listed_files = prelist_root(
        &root,
        root_id,
        &excludes,
        &mut arena,
        &mut dir_index,
        &files,
        &bytes,
        &errors,
        &skipped,
    );
    let mut frame_index: u32 = 1;
    src.emit(
        &arena,
        frame_index,
        files.load(Ordering::Relaxed),
        dirs.load(Ordering::Relaxed),
        bytes.load(Ordering::Relaxed),
        root_path,
    );

    for entry in walk {
        // 暂停：等待恢复或取消（50ms 轮询）。暂停期间没有周期帧，但导航/显示开关
        // 变化会置位 frame_request，在这里按请求补帧——暂停时上一级/下一级与开关照常可用
        while state.paused.load(Ordering::Relaxed) {
            if state.cancel.load(Ordering::Relaxed) {
                break;
            }
            if take_frame_request(state) {
                flush_unaccessible(&mut arena, &mut dir_index, &failed_dirs);
                frame_index += 1;
                src.emit(
                    &arena,
                    frame_index,
                    files.load(Ordering::Relaxed),
                    dirs.load(Ordering::Relaxed),
                    bytes.load(Ordering::Relaxed),
                    &last_dir,
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if state.cancel.load(Ordering::Relaxed) {
            cancelled.store(true, Ordering::Relaxed);
            break;
        }
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                // 无法读取的目录（权限不足等）：转为「不可访问」节点，随发现即时显示
                mark_unaccessible(err.path(), &root, &mut arena, &mut dir_index);
                errors.fetch_add(1, Ordering::Relaxed);
                continue;
            }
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
            let (id, _) = ensure_dir(&path, &mut arena, &mut dir_index);
            arena[id as usize].pending = false; // 开始扫描该目录：不再是占位
            dirs.fetch_add(1, Ordering::Relaxed);
            if let Some(s) = path.to_str() {
                last_dir = s.to_string();
            }
        } else if ft.is_file() && listed_files.remove(&path) {
            // 扫描开始时已预列入树并计数，不重复处理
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
                pending: false,
            });
            arena[parent as usize].children.push(id);
            add_size_to_ancestors(&mut arena, parent, size);
            files.fetch_add(1, Ordering::Relaxed);
            bytes.fetch_add(size, Ordering::Relaxed);
        }

        // 节流：按帧间隔推送实时预览帧与进度；预览根/显示开关变化时立即补一帧
        let now = Instant::now();
        let interval = state.frame_interval_ms.load(Ordering::Relaxed);
        let requested = take_frame_request(state);
        if requested || now.duration_since(last_emit) >= Duration::from_millis(interval) {
            last_emit = now;
            flush_unaccessible(&mut arena, &mut dir_index, &failed_dirs);
            frame_index += 1;
            src.emit(
                &arena,
                frame_index,
                files.load(Ordering::Relaxed),
                dirs.load(Ordering::Relaxed),
                bytes.load(Ordering::Relaxed),
                &last_dir,
            );
        }
    }

    // 大小已随入树增量聚合到各层祖先，无需再整体聚合

    // 收尾：补齐尚未入树的不可访问区域；清除「待扫描」标记（最终布局不占位）
    flush_unaccessible(&mut arena, &mut dir_index, &failed_dirs);
    for n in &mut arena {
        n.pending = false;
    }

    finish_scan(
        sink,
        session_id,
        state,
        root_path,
        started,
        arena,
        root_id,
        files.load(Ordering::Relaxed),
        dirs.load(Ordering::Relaxed),
        errors.load(Ordering::Relaxed),
        skipped.load(Ordering::Relaxed),
        cancelled.load(Ordering::Relaxed),
    );
}

/// 收尾：复位扫描/暂停标志、汇总、发布树、通知完成。
/// 先复位标志再发完成事件：前端收到「已取消/已完成」翻回扫描按钮时可立即重扫。
#[allow(clippy::too_many_arguments)]
fn finish_scan(
    sink: &dyn ScanSink,
    session_id: &str,
    state: &Arc<SessionScanState>,
    root_path: &str,
    started: Instant,
    arena: Vec<Node>,
    root_id: u32,
    files: u64,
    dirs: u64,
    errors: u64,
    skipped: u64,
    cancelled: bool,
) {
    state.scanning.store(false, Ordering::SeqCst);
    state.paused.store(false, Ordering::SeqCst);
    let summary = ScanSummary {
        session_id: session_id.to_string(),
        root_id,
        root_path: root_path.to_string(),
        total_size: arena[root_id as usize].size,
        files,
        dirs,
        errors,
        skipped,
        duration_ms: started.elapsed().as_millis() as u64,
        cancelled,
    };
    if !summary.cancelled {
        let tree = Tree {
            arena: Arc::new(arena),
            root: root_id,
            root_path: root_path.to_string(),
        };
        *state.tree.lock().unwrap_or_else(|e| e.into_inner()) = Some(tree);
    }
    sink.on_complete(&summary);
}
