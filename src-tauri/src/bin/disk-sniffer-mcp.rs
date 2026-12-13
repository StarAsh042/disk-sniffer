//! disk-sniffer-mcp：MCP stdio 服务器（只读磁盘空间分析）。
//!
//! 由 MCP 客户端（DSH、Claude Desktop、OpenCode 等）以子进程方式启动；
//! stdout 只输出 JSON-RPC，日志一律走 stderr。

use disk_sniffer_lib::mcp::tools::DiskSnifferMcp;
use rmcp::{transport::stdio, ServiceExt};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = DiskSnifferMcp::new();
    let running = server.serve(stdio()).await?;
    running.waiting().await?;
    Ok(())
}
