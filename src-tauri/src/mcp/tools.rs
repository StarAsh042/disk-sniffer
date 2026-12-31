//! MCP 工具服务器：把 `QueryApi` 暴露为六个只读工具（stdio）。
//!
//! 工具只返回元数据，不读文件内容、不写文件；所有日志走 stderr，
//! stdout 专供 JSON-RPC。

use std::path::PathBuf;
use std::sync::Arc;

use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{Implementation, ServerCapabilities, ServerConfig},
    schemars,
    service::NotificationContext,
    tool, tool_handler, tool_router, Json, RoleServer, ServerHandler,
};
use serde::Deserialize;

use super::{
    query::{Entry, FindResult, McpError, QueryApi, ScanStatus, Summary},
    status::{config_dir, StatusWriter},
};

/// 工具错误统一带上错误码前缀，客户端与 agent 都能识别。
fn tool_err(e: McpError) -> String {
    format!("{}: {e}", e.code())
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScanDirectoryParams {
    /// 要扫描的目录（绝对路径）
    pub path: String,
    /// 最多等待扫描完成的毫秒数（默认 10000，上限 120000）
    pub wait_ms: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionParams {
    /// scan_directory 返回的会话 id
    pub session_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListEntriesParams {
    /// scan_directory 返回的会话 id
    pub session_id: String,
    /// 目录路径：相对扫描根，或扫描根下的绝对路径；缺省为根
    pub path: Option<String>,
    /// 排序方式：size（默认）或 name
    pub sort: Option<String>,
    /// 最多返回条数（默认 100，上限 1000）
    pub limit: Option<usize>,
    /// 跳过条数
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FindFilesParams {
    /// scan_directory 返回的会话 id
    pub session_id: String,
    /// 名称通配符，如 *.log、report-?.xlsx
    pub pattern: Option<String>,
    /// 后缀列表（带不带点都行），如 ["jpg", "png"]
    pub ext: Option<Vec<String>>,
    /// 最小字节数
    pub min_size: Option<u64>,
    /// 最大字节数
    pub max_size: Option<u64>,
    /// 最多返回条数（默认 100，上限 1000）
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LargestFilesParams {
    /// scan_directory 返回的会话 id
    pub session_id: String,
    /// 返回前 N 个（默认 100，上限 1000）
    pub limit: Option<usize>,
}

/// 数组结果统一包成对象：MCP 的结构化输出以对象为根时兼容性最好。
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntryList {
    pub entries: Vec<Entry>,
}

#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileList {
    pub files: Vec<Entry>,
}

/// MCP 服务器。持有查询接口与状态心跳写入器。
#[derive(Clone)]
pub struct DiskSnifferMcp {
    api: Arc<QueryApi>,
    status: Arc<StatusWriter>,
    tool_router: ToolRouter<Self>,
}

impl Default for DiskSnifferMcp {
    fn default() -> Self {
        Self::new()
    }
}

#[tool_router(router = tool_router)]
impl DiskSnifferMcp {
    pub fn new() -> Self {
        // 可选的根目录白名单：%APPDATA%\disk-sniffer\mcp-roots.txt，一行一个根，空行与 # 注释忽略
        let roots_file = config_dir().join("mcp-roots.txt");
        let roots: Vec<PathBuf> = std::fs::read_to_string(&roots_file)
            .map(|raw| {
                raw.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default();
        let api = if roots.is_empty() {
            QueryApi::new()
        } else {
            QueryApi::with_allowed_roots(roots)
        };
        Self {
            api: Arc::new(api),
            status: StatusWriter::start(),
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        name = "scan_directory",
        description = "扫描一个目录，返回会话 id 与状态。默认最多等待 10 秒；未完成时用 get_scan_status 继续查询。"
    )]
    async fn scan_directory(
        &self,
        Parameters(p): Parameters<ScanDirectoryParams>,
    ) -> Result<Json<ScanStatus>, String> {
        // 扫描可能等待数秒，放到阻塞线程池，避免卡住 tokio 工作线程
        let api = self.api.clone();
        tokio::task::spawn_blocking(move || api.scan_directory(&p.path, p.wait_ms))
            .await
            .map_err(|e| format!("internal: {e}"))?
            .map(Json)
            .map_err(tool_err)
    }

    #[tool(
        name = "get_scan_status",
        description = "查询某个扫描会话的进度与状态。"
    )]
    fn get_scan_status(
        &self,
        Parameters(p): Parameters<SessionParams>,
    ) -> Result<Json<ScanStatus>, String> {
        self.api.status(&p.session_id).map(Json).map_err(tool_err)
    }

    #[tool(
        name = "get_summary",
        description = "扫描完成后的汇总：总大小、文件/目录数、可用空间、最大的根下条目。"
    )]
    fn get_summary(
        &self,
        Parameters(p): Parameters<SessionParams>,
    ) -> Result<Json<Summary>, String> {
        self.api.summary(&p.session_id).map(Json).map_err(tool_err)
    }

    #[tool(
        name = "list_entries",
        description = "列出某个目录下的条目（可排序、分页）。"
    )]
    fn list_entries(
        &self,
        Parameters(p): Parameters<ListEntriesParams>,
    ) -> Result<Json<EntryList>, String> {
        self.api
            .list_entries(
                &p.session_id,
                p.path.as_deref(),
                p.sort.as_deref(),
                p.limit,
                p.offset,
            )
            .map(|entries| Json(EntryList { entries }))
            .map_err(tool_err)
    }

    #[tool(
        name = "find_files",
        description = "在整棵树里查找文件：名称通配符、后缀、大小区间可组合。"
    )]
    fn find_files(
        &self,
        Parameters(p): Parameters<FindFilesParams>,
    ) -> Result<Json<FindResult>, String> {
        self.api
            .find_files(
                &p.session_id,
                p.pattern.as_deref(),
                p.ext.as_deref(),
                p.min_size,
                p.max_size,
                p.limit,
            )
            .map(Json)
            .map_err(tool_err)
    }

    #[tool(
        name = "get_largest_files",
        description = "整棵树里最大的文件（默认 100，上限 1000）。"
    )]
    fn get_largest_files(
        &self,
        Parameters(p): Parameters<LargestFilesParams>,
    ) -> Result<Json<FileList>, String> {
        self.api
            .largest_files(&p.session_id, p.limit)
            .map(|files| Json(FileList { files }))
            .map_err(tool_err)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DiskSnifferMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "disk-sniffer",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "只读磁盘空间分析。先 scan_directory 扫描目录，再用 get_summary / list_entries / \
                 find_files / get_largest_files 查询结果；不会修改或删除任何文件。",
            )
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        if let Some(info) = context.peer.peer_info() {
            self.status
                .set_client(&info.client_info.name, &info.client_info.version);
        }
    }
}
