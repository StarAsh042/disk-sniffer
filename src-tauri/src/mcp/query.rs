//! MCP 只读查询接口：启动扫描会话，并在已完成的 arena 树上做汇总 / 列目录 / 查找 / Top N。
//!
//! 所有查询都按会话隔离，复用 `state::AppState` 与 `scan::run_scan_with_sink`，
//! 不依赖 Tauri，也不写任何文件。

use std::collections::HashMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::scan::{self, ScanSink};
use crate::state::{AppState, Kind, ScanProgress, ScanSummary, SessionScanState, Tree};
use schemars::JsonSchema;
use serde::Serialize;

/// 默认单次响应条目上限。
pub const DEFAULT_LIMIT: usize = 100;
/// 单次响应条目上限（保护 agent 上下文）。
pub const MAX_LIMIT: usize = 1000;
/// 同时保留的扫描会话上限，超出后淘汰最旧的已完成会话。
const MAX_SESSIONS: usize = 8;
/// `scan_directory` 默认等待完成的时间。
const DEFAULT_WAIT_MS: u64 = 10_000;
/// `scan_directory` 最多等待完成的时间。
const MAX_WAIT_MS: u64 = 120_000;

/// MCP 调用错误：工具层转成结构化错误（code + message），不 panic。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpError {
    NotFound(String),
    Invalid(String),
    Forbidden(String),
    Busy(String),
}

impl McpError {
    pub fn code(&self) -> &'static str {
        match self {
            McpError::NotFound(_) => "not_found",
            McpError::Invalid(_) => "invalid_params",
            McpError::Forbidden(_) => "forbidden",
            McpError::Busy(_) => "busy",
        }
    }
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            McpError::NotFound(m)
            | McpError::Invalid(m)
            | McpError::Forbidden(m)
            | McpError::Busy(m) => {
                write!(f, "{m}")
            }
        }
    }
}

impl std::error::Error for McpError {}

/// 一次扫描会话所处的阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ScanPhase {
    Scanning,
    Done,
    Cancelled,
    Error,
}

/// 扫描会话的状态快照（`scan_directory` / `get_scan_status` 的返回）。
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatus {
    pub session_id: String,
    pub root_path: String,
    pub state: ScanPhase,
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub errors: u64,
    pub skipped: u64,
    pub current: String,
    pub total_size: u64,
    pub duration_ms: u64,
    pub error: Option<String>,
}

impl ScanStatus {
    fn new(session_id: String, root_path: String) -> Self {
        Self {
            session_id,
            root_path,
            state: ScanPhase::Scanning,
            files: 0,
            dirs: 0,
            bytes: 0,
            errors: 0,
            skipped: 0,
            current: String::new(),
            total_size: 0,
            duration_ms: 0,
            error: None,
        }
    }
}

/// 扫描结果里的一个条目。
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: u32,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
    pub kind: Kind,
    pub children: usize,
}

/// 目录汇总（`get_summary` 的返回）。
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub session_id: String,
    pub root_path: String,
    pub total_size: u64,
    pub files: u64,
    pub dirs: u64,
    pub errors: u64,
    pub skipped: u64,
    /// 可用空间快照（仅整卷扫描时有）
    pub free_bytes: Option<u64>,
    /// 根下最大的若干条目
    pub top_entries: Vec<Entry>,
}

/// 查找结果（`find_files` 的返回）。
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FindResult {
    pub matches: Vec<Entry>,
    pub truncated: bool,
}

/// 扫描线程的接收端：只把进度 / 结果写进会话状态表，不计算预览帧。
struct StatusSink {
    scans: Arc<Mutex<HashMap<String, ScanStatus>>>,
    session_id: String,
}

impl ScanSink for StatusSink {
    fn wants_frames(&self) -> bool {
        false
    }

    fn on_frame(&self, _frame: &scan::ScanFramePayload) {}

    fn on_progress(&self, p: &ScanProgress) {
        let mut scans = self.scans.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = scans.get_mut(&self.session_id) {
            s.files = p.files;
            s.dirs = p.dirs;
            s.bytes = p.bytes;
            s.current = p.current.clone();
        }
    }

    fn on_complete(&self, summary: &ScanSummary) {
        let mut scans = self.scans.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = scans.get_mut(&self.session_id) {
            s.state = if summary.cancelled {
                ScanPhase::Cancelled
            } else {
                ScanPhase::Done
            };
            s.files = summary.files;
            s.dirs = summary.dirs;
            s.bytes = summary.total_size;
            s.errors = summary.errors;
            s.skipped = summary.skipped;
            s.total_size = summary.total_size;
            s.duration_ms = summary.duration_ms;
            s.current = String::new();
        }
    }

    fn on_error(&self, message: &str) {
        let mut scans = self.scans.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = scans.get_mut(&self.session_id) {
            s.state = ScanPhase::Error;
            s.error = Some(message.to_string());
        }
    }
}

/// 只读查询接口。可在多线程间共享（MCP 服务器持有它）。
pub struct QueryApi {
    state: Arc<AppState>,
    scans: Arc<Mutex<HashMap<String, ScanStatus>>>,
    next_id: AtomicU64,
    /// 允许扫描的根目录；为空表示不限制（仍要求路径真实存在）
    allowed_roots: Vec<PathBuf>,
}

impl Default for QueryApi {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryApi {
    pub fn new() -> Self {
        Self {
            state: Arc::new(AppState::new()),
            scans: Arc::new(Mutex::new(HashMap::new())),
            next_id: AtomicU64::new(0),
            allowed_roots: Vec::new(),
        }
    }

    pub fn with_allowed_roots(roots: Vec<PathBuf>) -> Self {
        Self {
            allowed_roots: roots,
            ..Self::new()
        }
    }

    /// 启动一次扫描。最多等待 `wait_ms`（默认 10 秒）让扫描完成或先返回进行中的状态；
    /// 之后的进度用 `status` 查询。
    pub fn scan_directory(&self, path: &str, wait_ms: Option<u64>) -> Result<ScanStatus, McpError> {
        let dir = PathBuf::from(path);
        if !dir.is_dir() {
            return Err(McpError::Invalid(format!("路径不存在或不是目录：{path}")));
        }
        self.check_allowed(&dir)?;

        let session_id = format!("mcp-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        self.evict_old_sessions();
        let st = self.state.session(&session_id);
        if st.scanning.load(Ordering::SeqCst) {
            return Err(McpError::Busy("该会话已有扫描正在进行".into()));
        }
        self.scans.lock().unwrap_or_else(|e| e.into_inner()).insert(
            session_id.clone(),
            ScanStatus::new(session_id.clone(), path.to_string()),
        );

        st.cancel.store(false, Ordering::SeqCst);
        st.paused.store(false, Ordering::SeqCst);
        st.frame_request.store(false, Ordering::SeqCst);
        st.scanning.store(true, Ordering::SeqCst);

        let sink = Arc::new(StatusSink {
            scans: self.scans.clone(),
            session_id: session_id.clone(),
        });
        let scan_session = session_id.clone();
        let scan_path = path.to_string();
        std::thread::spawn(move || scan::run_scan_with_sink(scan_session, st, scan_path, sink));

        let wait = wait_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS);
        let deadline = Instant::now() + Duration::from_millis(wait);
        loop {
            let status = self.status(&session_id)?;
            if status.state != ScanPhase::Scanning || Instant::now() >= deadline {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 查询会话状态。
    pub fn status(&self, session_id: &str) -> Result<ScanStatus, McpError> {
        self.scans
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .cloned()
            .ok_or_else(|| McpError::NotFound(format!("未知会话：{session_id}")))
    }

    /// 扫描完成后的目录汇总。
    pub fn summary(&self, session_id: &str) -> Result<Summary, McpError> {
        let status = self.status(session_id)?;
        let tree = self.tree(session_id)?;
        let root = &tree.arena[tree.root as usize];
        let mut top: Vec<Entry> = root.children.iter().map(|&c| entry(&tree, c)).collect();
        top.sort_by_key(|a| std::cmp::Reverse(a.size));
        top.truncate(20);
        let free_bytes = root
            .children
            .iter()
            .map(|&c| &tree.arena[c as usize])
            .find(|n| n.kind == Kind::Free)
            .map(|n| n.size);
        Ok(Summary {
            session_id: status.session_id,
            root_path: tree.root_path.clone(),
            total_size: root.size,
            files: status.files,
            dirs: status.dirs,
            errors: status.errors,
            skipped: status.skipped,
            free_bytes,
            top_entries: top,
        })
    }

    /// 列出某个目录下的条目。`path` 缺省为扫描根，可传相对路径或根下的绝对路径。
    pub fn list_entries(
        &self,
        session_id: &str,
        path: Option<&str>,
        sort: Option<&str>,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Entry>, McpError> {
        let tree = self.tree(session_id)?;
        let id = resolve(&tree, path)?;
        let mut kids = tree.arena[id as usize].children.clone();
        match sort.unwrap_or("size") {
            "name" => kids.sort_by(|&a, &b| {
                tree.arena[a as usize]
                    .name
                    .to_lowercase()
                    .cmp(&tree.arena[b as usize].name.to_lowercase())
            }),
            "size" => kids.sort_by(|&a, &b| {
                tree.arena[b as usize]
                    .size
                    .cmp(&tree.arena[a as usize].size)
            }),
            other => {
                return Err(McpError::Invalid(format!(
                    "未知排序方式：{other}（size / name）"
                )))
            }
        }
        let limit = clamp_limit(limit);
        let offset = offset.unwrap_or(0);
        Ok(kids
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|c| entry(&tree, c))
            .collect())
    }

    /// 在整棵树里查找文件：名称通配符、后缀、大小区间可组合。
    pub fn find_files(
        &self,
        session_id: &str,
        pattern: Option<&str>,
        ext: Option<&[String]>,
        min_size: Option<u64>,
        max_size: Option<u64>,
        limit: Option<usize>,
    ) -> Result<FindResult, McpError> {
        let tree = self.tree(session_id)?;
        let limit = clamp_limit(limit);
        let exts: Vec<String> = ext
            .unwrap_or_default()
            .iter()
            .map(|e| e.trim().trim_start_matches('.').to_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        let mut matches = Vec::new();
        let mut truncated = false;
        for (id, node) in tree.arena.iter().enumerate() {
            if node.kind != Kind::File {
                continue;
            }
            if let Some(p) = pattern {
                if !wildcard_match(p, &node.name) {
                    continue;
                }
            }
            if !exts.is_empty() && !exts.iter().any(|e| ext_matches(&node.name, e)) {
                continue;
            }
            if min_size.is_some_and(|m| node.size < m) || max_size.is_some_and(|m| node.size > m) {
                continue;
            }
            if matches.len() >= limit {
                truncated = true;
                break;
            }
            matches.push(entry(&tree, id as u32));
        }
        Ok(FindResult { matches, truncated })
    }

    /// 整棵树里最大的文件。
    pub fn largest_files(
        &self,
        session_id: &str,
        limit: Option<usize>,
    ) -> Result<Vec<Entry>, McpError> {
        let tree = self.tree(session_id)?;
        let limit = clamp_limit(limit);
        let mut files: Vec<Entry> = tree
            .arena
            .iter()
            .enumerate()
            .filter(|(_, n)| n.kind == Kind::File)
            .map(|(id, _)| entry(&tree, id as u32))
            .collect();
        files.sort_by_key(|a| std::cmp::Reverse(a.size));
        files.truncate(limit);
        Ok(files)
    }

    // ---------- 内部 ----------

    fn session_state(&self, session_id: &str) -> Option<Arc<SessionScanState>> {
        self.state
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .cloned()
    }

    fn tree(&self, session_id: &str) -> Result<Tree, McpError> {
        let st = self
            .session_state(session_id)
            .ok_or_else(|| McpError::NotFound(format!("未知会话：{session_id}")))?;
        let tree = st.tree.lock().unwrap_or_else(|e| e.into_inner()).clone();
        tree.ok_or_else(|| {
            McpError::NotFound(
                "扫描尚未完成，暂无可查询的树（先用 get_scan_status 查看进度）".into(),
            )
        })
    }

    fn check_allowed(&self, path: &Path) -> Result<(), McpError> {
        if self.allowed_roots.is_empty() || self.allowed_roots.iter().any(|r| path_under(path, r)) {
            return Ok(());
        }
        Err(McpError::Forbidden(format!(
            "路径不在允许的根目录内：{}",
            path.display()
        )))
    }

    /// 会话数超限时淘汰最旧的已完成会话（正在扫描的保留）。
    fn evict_old_sessions(&self) {
        let mut scans = self.scans.lock().unwrap_or_else(|e| e.into_inner());
        if scans.len() < MAX_SESSIONS {
            return;
        }
        let oldest = scans
            .iter()
            .filter(|(_, s)| s.state != ScanPhase::Scanning)
            .min_by_key(|(id, _)| {
                id.strip_prefix("mcp-")
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(u64::MAX)
            })
            .map(|(id, _)| id.clone());
        if let Some(id) = oldest {
            scans.remove(&id);
            self.state
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        }
    }
}

fn clamp_limit(limit: Option<usize>) -> usize {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// `path` 是否位于 `root` 之下（Windows 路径大小写不敏感）。
fn path_under(path: &Path, root: &Path) -> bool {
    // 任何一段是 ".." 都视为越界（词法比较前必须拒绝，否则 root/../outside 会通过）
    if path
        .components()
        .chain(root.components())
        .any(|c| matches!(c, Component::ParentDir))
    {
        return false;
    }
    let p: Vec<_> = path.components().collect();
    let r: Vec<_> = root.components().collect();
    p.len() >= r.len()
        && p.iter().zip(&r).all(|(a, b)| {
            a.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
        })
}

/// 把相对路径或根下绝对路径解析成节点 id；拒绝 `..` 越界。
fn resolve(tree: &Tree, path: Option<&str>) -> Result<u32, McpError> {
    let mut cur = tree.root;
    let Some(path) = path.map(str::trim).filter(|p| !p.is_empty()) else {
        return Ok(cur);
    };
    let root = Path::new(&tree.root_path);
    let given = Path::new(path);
    let rel: PathBuf = if given.is_absolute() {
        let p: Vec<_> = given.components().collect();
        let r: Vec<_> = root.components().collect();
        if p.len() < r.len()
            || !p.iter().zip(&r).all(|(a, b)| {
                a.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
            })
        {
            return Err(McpError::Forbidden(format!("路径不在扫描根内：{path}")));
        }
        p[r.len()..].iter().collect()
    } else {
        given.to_path_buf()
    };
    for comp in rel.components() {
        let name = comp.as_os_str().to_string_lossy();
        if name.is_empty() || name == "." {
            continue;
        }
        if name == ".." {
            return Err(McpError::Forbidden("路径不允许包含 ..".into()));
        }
        let found = tree.arena[cur as usize]
            .children
            .iter()
            .find(|&&c| tree.arena[c as usize].name.eq_ignore_ascii_case(&name))
            .copied();
        cur = found.ok_or_else(|| {
            McpError::NotFound(format!(
                "条目不存在：{name}（父节点 {}）",
                tree.arena[cur as usize].name
            ))
        })?;
    }
    Ok(cur)
}

fn entry(tree: &Tree, id: u32) -> Entry {
    let n = &tree.arena[id as usize];
    Entry {
        id,
        name: n.name.clone(),
        path: node_path(tree, id),
        size: n.size,
        is_dir: n.kind == Kind::Dir,
        kind: n.kind,
        children: n.children.len(),
    }
}

/// 沿父链拼出完整路径（根路径来自扫描设置）。
fn node_path(tree: &Tree, id: u32) -> String {
    let mut parts = Vec::new();
    let mut cur = Some(id);
    while let Some(c) = cur {
        let n = &tree.arena[c as usize];
        if n.parent.is_some() {
            parts.push(n.name.clone());
        }
        cur = n.parent;
    }
    parts.reverse();
    let mut p = PathBuf::from(&tree.root_path);
    for part in parts {
        p.push(part);
    }
    p.to_string_lossy().into_owned()
}

/// 通配符匹配（`*` / `?`，大小写不敏感）。
fn wildcard_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni) = (0usize, 0usize);
    let (mut star, mut mark) = (usize::MAX, 0usize);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = pi;
            pi += 1;
            mark = ni;
        } else if star != usize::MAX {
            pi = star + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn ext_matches(name: &str, ext: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, e)| e.to_lowercase() == ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.txt"), vec![0u8; 100]).unwrap();
        std::fs::write(root.join("b.jpg"), vec![0u8; 200]).unwrap();
        std::fs::write(root.join("sub").join("c.txt"), vec![0u8; 300]).unwrap();
        std::fs::write(root.join("sub").join("d.bin"), vec![0u8; 400]).unwrap();
        root
    }

    fn scanned(root: &Path) -> QueryApi {
        let api = QueryApi::new();
        let s = api
            .scan_directory(&root.to_string_lossy(), Some(30_000))
            .expect("扫描应成功");
        assert_eq!(s.state, ScanPhase::Done);
        api
    }

    #[test]
    fn scan_summary_and_status() {
        let root = fixture("disk-sniffer-mcp-summary");
        let api = QueryApi::new();
        let s = api
            .scan_directory(&root.to_string_lossy(), Some(30_000))
            .unwrap();
        assert_eq!(s.state, ScanPhase::Done);
        assert_eq!(s.files, 4);
        assert_eq!(s.total_size, 1000);
        // 状态查询与扫描结果一致
        assert_eq!(api.status(&s.session_id).unwrap().total_size, 1000);
        let sum = api.summary(&s.session_id).unwrap();
        assert_eq!(sum.total_size, 1000);
        assert_eq!(sum.files, 4);
        assert!(sum
            .top_entries
            .iter()
            .any(|e| e.name == "sub" && e.size == 700));
        assert!(api.status("nope").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_entries_sorts_and_resolves_paths() {
        let root = fixture("disk-sniffer-mcp-entries");
        let api = scanned(&root);
        let id = api
            .scan_directory(&root.to_string_lossy(), Some(30_000))
            .unwrap()
            .session_id;
        // 根：按大小降序，sub(700) 在 a/b 之前
        let top = api
            .list_entries(&id, None, Some("size"), None, None)
            .unwrap();
        assert_eq!(top[0].name, "sub");
        assert_eq!(top[0].size, 700);
        // 按名称排序
        let by_name = api
            .list_entries(&id, None, Some("name"), None, None)
            .unwrap();
        assert_eq!(by_name.first().unwrap().name, "a.txt");
        // 相对路径与绝对路径都能解析到同一节点
        let rel = api
            .list_entries(&id, Some("sub"), None, None, None)
            .unwrap();
        assert_eq!(rel.len(), 2);
        let abs = api
            .list_entries(
                &id,
                Some(&root.join("sub").to_string_lossy()),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(abs.len(), 2);
        // 分页
        let page = api
            .list_entries(&id, None, Some("size"), Some(1), Some(1))
            .unwrap();
        assert_eq!(page.len(), 1);
        assert!(api
            .list_entries(&id, Some("missing"), None, None, None)
            .is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn find_files_combines_filters() {
        let root = fixture("disk-sniffer-mcp-find");
        let api = QueryApi::new();
        let id = api
            .scan_directory(&root.to_string_lossy(), Some(30_000))
            .unwrap()
            .session_id;
        let all = api.find_files(&id, None, None, None, None, None).unwrap();
        assert_eq!(all.matches.len(), 4);
        let txt = api
            .find_files(
                &id,
                None,
                Some(&["txt".into(), ".jpg".into()]),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(txt.matches.len(), 3);
        let glob = api
            .find_files(&id, Some("*.TXT"), None, None, None, None)
            .unwrap();
        assert_eq!(glob.matches.len(), 2, "通配符应大小写不敏感");
        let big = api
            .find_files(&id, None, None, Some(300), None, None)
            .unwrap();
        assert_eq!(big.matches.len(), 2, "≥300 字节：c.txt 与 d.bin");
        let limited = api
            .find_files(&id, None, None, None, None, Some(2))
            .unwrap();
        assert_eq!(limited.matches.len(), 2);
        assert!(limited.truncated);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn largest_files_are_sorted() {
        let root = fixture("disk-sniffer-mcp-largest");
        let api = QueryApi::new();
        let id = api
            .scan_directory(&root.to_string_lossy(), Some(30_000))
            .unwrap()
            .session_id;
        let top = api.largest_files(&id, Some(2)).unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].name, "d.bin");
        assert_eq!(top[0].size, 400);
        assert_eq!(top[1].size, 300);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn allowed_roots_are_enforced() {
        let root = fixture("disk-sniffer-mcp-roots");
        let api = QueryApi::with_allowed_roots(vec![root.clone()]);
        assert!(api
            .scan_directory(&root.to_string_lossy(), Some(1000))
            .is_ok());
        let outside = std::env::temp_dir();
        let err = api
            .scan_directory(&outside.to_string_lossy(), Some(1000))
            .unwrap_err();
        assert!(matches!(err, McpError::Forbidden(_)), "{err:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wildcard_matcher() {
        assert!(wildcard_match("*", "anything"));
        assert!(wildcard_match("*.txt", "A.TXT"));
        assert!(wildcard_match("a?c", "abc"));
        assert!(!wildcard_match("a?c", "abbc"));
        assert!(wildcard_match("report-*.xlsx", "report-2026.xlsx"));
        assert!(!wildcard_match("report-*.xlsx", "report-2026.csv"));
    }

    /// 回归（D9）：allowed_roots 校验必须拒绝 '..' 穿越（不能只比较前 N 个分量）。
    #[test]
    fn audit_allowed_roots_reject_parent_dir_traversal() {
        let base = std::env::temp_dir().join("disk-sniffer-audit-d9");
        let _ = std::fs::remove_dir_all(&base);
        let allowed = base.join("allowed");
        let outside = base.join("outside");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), b"x").unwrap();

        let api = QueryApi::with_allowed_roots(vec![allowed.clone()]);
        let escape = allowed.join("..").join("outside");
        let err = api
            .scan_directory(&escape.to_string_lossy(), Some(1000))
            .expect_err("含 .. 的越界路径必须被拒绝");
        assert!(matches!(err, McpError::Forbidden(_)), "{err:?}");
        // 合法路径仍可用
        assert!(api
            .scan_directory(&allowed.to_string_lossy(), Some(1000))
            .is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 回归（D10）：会话淘汰必须按编号淘汰最旧会话（原来把 "mcp-N" 当 u64 解析失败）。
    #[test]
    fn audit_evict_old_sessions_keeps_newest() {
        let root = fixture("disk-sniffer-mcp-evict");
        let api = QueryApi::new();
        let rooted = root.to_string_lossy().into_owned();
        for _ in 0..12 {
            let s = api
                .scan_directory(&rooted, Some(30_000))
                .expect("扫描应成功");
            assert_eq!(s.state, ScanPhase::Done);
        }
        // 容量 8：淘汰 mcp-0..mcp-3，保留 mcp-4..mcp-11
        for i in 0..4u64 {
            assert!(
                matches!(api.status(&format!("mcp-{i}")), Err(McpError::NotFound(_))),
                "最旧会话 mcp-{i} 应被淘汰"
            );
        }
        for i in 4..12u64 {
            assert!(
                api.status(&format!("mcp-{i}")).is_ok(),
                "较新会话 mcp-{i} 应保留"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归（D11）：完成时 StatusSink 要写入 bytes=total_size 与 errors/skipped，summary 应透传。
    #[test]
    fn audit_on_complete_persists_bytes_and_summary_counts() {
        let root = fixture("disk-sniffer-mcp-status");
        let api = QueryApi::new();
        let s = api
            .scan_directory(&root.to_string_lossy(), Some(30_000))
            .unwrap();
        assert_eq!(s.state, ScanPhase::Done);

        let sink = StatusSink {
            scans: api.scans.clone(),
            session_id: s.session_id.clone(),
        };
        sink.on_complete(&ScanSummary {
            session_id: s.session_id.clone(),
            root_id: 0,
            root_path: root.to_string_lossy().into_owned(),
            total_size: 4321,
            files: 4,
            dirs: 2,
            errors: 5,
            skipped: 7,
            duration_ms: 1,
            cancelled: false,
        });

        let status = api.status(&s.session_id).unwrap();
        assert_eq!(status.bytes, 4321, "on_complete 应把 total_size 写入 bytes");
        let sum = api.summary(&s.session_id).unwrap();
        assert_eq!(sum.errors, 5, "summary 应返回扫描摘要中的 errors");
        assert_eq!(sum.skipped, 7, "summary 应返回扫描摘要中的 skipped");
        let _ = std::fs::remove_dir_all(&root);
    }
}
