//! 共享状态与数据结构。
//!
//! 文件树用 arena（Vec<Node>）存储，节点 id 就是数组下标。
//! 构造时保证「子节点下标 > 父节点下标」，因此聚合可以直接倒序累加。
//! 扫描状态按窗口 label 隔离，支持多窗口并行扫描、事件定向推送。

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// 实时预览帧参数：扫描线程按此节拍推送预览，布局只到浅层、限制矩形总量。
pub const FRAME_INTERVAL_MS: u64 = 500;
pub const FRAME_MAX_DEPTH: u32 = 3;
pub const FRAME_MAX_RECTS: usize = 2000;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Dir,
    File,
    /// 磁盘可用空间（扫描启动时的快照，不计入目录大小聚合）
    Free,
    /// 权限不足无法读入的区域（大小未知）
    Unaccessible,
}

#[derive(Debug)]
pub struct Node {
    pub name: String,
    pub parent: Option<u32>,
    pub kind: Kind,
    pub size: u64,
    pub children: Vec<u32>,
    /// 「待扫描」：扫描开始时预列的一级目录，尚未开始扫描、大小未知。
    /// 布局时按占位大小显示，保证一级目录在扫描一开始就整体可见。
    pub pending: bool,
}

/// 一次扫描得到的完整文件树。
#[derive(Clone, Debug)]
pub struct Tree {
    pub arena: std::sync::Arc<Vec<Node>>,
    pub root: u32,
    pub root_path: String,
}

/// 倒序累加子节点大小到父节点（依赖「子节点下标 > 父节点下标」的 arena
/// 构建顺序不变量）。扫描走增量聚合（见 scan.rs），此函数保留为工具函数，
/// 供测试与修复使用。
#[allow(dead_code)]
pub fn aggregate_sizes(arena: &mut [Node]) {
    for i in (0..arena.len()).rev() {
        let parent = arena[i].parent;
        let size = arena[i].size;
        if let Some(p) = parent {
            arena[p as usize].size += size;
        }
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::*;

    #[test]
    fn aggregate_sizes_sums_children_into_parents() {
        let mut arena = vec![
            Node {
                name: "root".into(),
                parent: None,
                kind: Kind::Dir,
                size: 0,
                children: vec![1, 2],
                pending: false,
            },
            Node {
                name: "dir".into(),
                parent: Some(0),
                kind: Kind::Dir,
                size: 0,
                children: vec![3],
                pending: false,
            },
            Node {
                name: "f1".into(),
                parent: Some(0),
                kind: Kind::File,
                size: 100,
                children: vec![],
                pending: false,
            },
            Node {
                name: "f2".into(),
                parent: Some(1),
                kind: Kind::File,
                size: 50,
                children: vec![],
                pending: false,
            },
        ];
        aggregate_sizes(&mut arena);
        assert_eq!(arena[1].size, 50);
        assert_eq!(arena[0].size, 150);
    }
}

/// 全局默认帧间隔：新会话继承该值（设置保存时同步更新）。
pub static DEFAULT_FRAME_INTERVAL_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(FRAME_INTERVAL_MS);

/// 每个会话（标签）独立的扫描状态。
pub struct SessionScanState {
    pub tree: Mutex<Option<Tree>>,
    /// 实时预览根节点：扫描中前端导航时切换，帧按该子树布局
    pub preview_root: Mutex<u32>,
    /// 实时预览视口（前端内容区尺寸），由前端在挂载与缩放时同步
    pub viewport: Mutex<(f64, f64)>,
    /// 实时预览帧间隔（毫秒），0 表示每处理一个条目就出一帧（测试用）
    pub frame_interval_ms: std::sync::atomic::AtomicU64,
    /// 显示开关：可用空间 / 不可访问空间（layout 过滤用）
    pub show_free: AtomicBool,
    pub show_unaccessible: AtomicBool,
    /// 扫描排除规则：名称（任意层级的目录/文件）或路径前缀，大小写不敏感
    pub excludes: Mutex<Vec<String>>,
    /// 扫描引擎（自动 / MFT / 遍历）
    pub engine: Mutex<ScanEngine>,
    /// 扫描暂停标志：暂停时扫描循环等待恢复，取消仍即时生效
    pub paused: AtomicBool,
    /// 请求扫描线程立即补一帧：预览根（导航）或显示开关变化时由命令置位。
    /// 暂停期间没有周期帧，但扫描线程仍会响应此请求，保证导航与开关在暂停时可用。
    pub frame_request: AtomicBool,
    pub scanning: AtomicBool,
    pub cancel: AtomicBool,
}

impl SessionScanState {
    pub fn new() -> Self {
        Self {
            tree: Mutex::new(None),
            preview_root: Mutex::new(0),
            viewport: Mutex::new((1280.0, 720.0)),
            frame_interval_ms: std::sync::atomic::AtomicU64::new(
                DEFAULT_FRAME_INTERVAL_MS.load(std::sync::atomic::Ordering::SeqCst),
            ),
            show_free: AtomicBool::new(false),
            show_unaccessible: AtomicBool::new(false),
            excludes: Mutex::new(Vec::new()),
            engine: Mutex::new(ScanEngine::Auto),
            paused: AtomicBool::new(false),
            frame_request: AtomicBool::new(false),
            scanning: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
        }
    }
}

/// 扫描引擎：自动（卷根优先 MFT）/ 强制 MFT / 标准遍历。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ScanEngine {
    #[default]
    Auto,
    Mft,
    Walk,
}

impl ScanEngine {
    pub fn parse(s: &str) -> Self {
        match s {
            "mft" => Self::Mft,
            "walk" => Self::Walk,
            _ => Self::Auto,
        }
    }
}

/// 全局应用状态：按会话 id 管理各标签的扫描状态。
pub struct AppState {
    pub sessions: Mutex<HashMap<String, Arc<SessionScanState>>>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// 取（或创建）指定会话的扫描状态。
    pub fn session(&self, id: &str) -> Arc<SessionScanState> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id.to_string())
            .or_insert_with(|| Arc::new(SessionScanState::new()))
            .clone()
    }
}

/// 扫描进度事件（scan-progress）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub session_id: String,
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    /// 所在卷已用空间快照（ETA 估算分母）
    pub used_bytes: u64,
    pub current: String,
}

/// 扫描完成事件（scan-complete）。
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanSummary {
    pub session_id: String,
    pub root_id: u32,
    pub root_path: String,
    pub total_size: u64,
    pub files: u64,
    pub dirs: u64,
    pub errors: u64,
    pub skipped: u64,
    pub duration_ms: u64,
    pub cancelled: bool,
}
