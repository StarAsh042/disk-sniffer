//! MCP（Model Context Protocol）支持。
//!
//! 把 disk-sniffer 的扫描结果以**只读**查询接口暴露给 agent。
//! 本模块与 Tauri 无关：GUI 与独立的 `disk-sniffer-mcp` 可执行文件共用。

pub mod query;
pub mod status;
pub mod tools;

pub use query::{
    Entry, FindResult, McpError, QueryApi, ScanPhase, ScanStatus, Summary, DEFAULT_LIMIT, MAX_LIMIT,
};
