//! 共享状态与数据结构。
//!
//! 文件树用 arena（Vec<Node>）存储，节点 id 就是数组下标。
//! 构造时保证「子节点下标 > 父节点下标」，因此聚合可以直接倒序累加。

use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Dir,
    File,
}

#[derive(Debug)]
pub struct Node {
    pub name: String,
    pub parent: Option<u32>,
    pub kind: Kind,
    pub size: u64,
    pub children: Vec<u32>,
}

/// 一次扫描得到的完整文件树。
#[derive(Clone, Debug)]
pub struct Tree {
    pub arena: std::sync::Arc<Vec<Node>>,
    pub root: u32,
    pub root_path: String,
}

pub struct AppState {
    pub tree: Mutex<Option<Tree>>,
    pub scanning: AtomicBool,
    pub cancel: AtomicBool,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            tree: Mutex::new(None),
            scanning: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
        }
    }
}

/// 扫描进度事件（scan-progress）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub current: String,
}

/// 扫描完成事件（scan-complete）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanSummary {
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
