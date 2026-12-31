//! MCP 运行状态心跳：MCP 服务器每 3 秒写一次 `mcp-status.json`，
//! GUI 设置页读取它显示「连接成功」指示灯。
//!
//! 文件位置：`%APPDATA%\disk-sniffer\mcp-status.json`。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// 心跳超过该时长未更新即视为已断开。
pub const STALE_MS: u64 = 8_000;
/// 心跳间隔。
const HEARTBEAT_MS: u64 = 3_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

/// 写入磁盘的状态快照。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStatus {
    pub pid: u32,
    pub server_version: String,
    pub started_at: u64,
    pub last_seen: u64,
    /// 最近一次完成握手的客户端（来自 initialize 的 clientInfo）
    pub client: Option<ClientInfo>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `%APPDATA%\disk-sniffer`（可用 `DISK_SNIFFER_CONFIG_DIR` 覆盖，测试/便携安装用；
/// 取不到时退到临时目录）。
pub fn config_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("DISK_SNIFFER_CONFIG_DIR") {
        return PathBuf::from(p);
    }
    std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("disk-sniffer")
}

pub fn status_path() -> PathBuf {
    config_dir().join("mcp-status.json")
}

/// 读取状态文件（文件不存在或内容损坏都返回 None）。
pub fn read_status() -> Option<McpStatus> {
    let raw = std::fs::read_to_string(status_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

/// 心跳是否仍然新鲜。
pub fn is_alive(status: &McpStatus) -> bool {
    now_ms().saturating_sub(status.last_seen) < STALE_MS
}

/// MCP 服务器进程内的状态写入器：启动时写一次，之后每 3 秒心跳。
/// 最后一个引用释放时删除状态文件（进程被强杀时文件保留，但会自然过期）。
pub struct StatusWriter {
    status: Mutex<McpStatus>,
    path: PathBuf,
    stopped: AtomicBool,
}

impl StatusWriter {
    pub fn start() -> Arc<Self> {
        let now = now_ms();
        let writer = Arc::new(Self {
            status: Mutex::new(McpStatus {
                pid: std::process::id(),
                server_version: env!("CARGO_PKG_VERSION").to_string(),
                started_at: now,
                last_seen: now,
                client: None,
            }),
            path: status_path(),
            stopped: AtomicBool::new(false),
        });
        writer.flush();
        let weak = Arc::downgrade(&writer);
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(HEARTBEAT_MS));
            match weak.upgrade() {
                Some(w) if !w.stopped.load(Ordering::Relaxed) => w.flush(),
                _ => break,
            }
        });
        writer
    }

    /// 记录完成握手的客户端信息。
    pub fn set_client(&self, name: &str, version: &str) {
        {
            let mut s = self.status.lock().unwrap_or_else(|e| e.into_inner());
            s.client = Some(ClientInfo {
                name: name.to_string(),
                version: version.to_string(),
            });
        }
        self.flush();
    }

    fn flush(&self) {
        let snapshot = {
            let mut s = self.status.lock().unwrap_or_else(|e| e.into_inner());
            s.last_seen = now_ms();
            s.clone()
        };
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string(&snapshot) {
            let _ = std::fs::write(&self.path, json);
        }
    }
}

impl Drop for StatusWriter {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_after_threshold() {
        let mut s = McpStatus {
            pid: 1,
            server_version: "0".into(),
            started_at: 0,
            last_seen: now_ms(),
            client: None,
        };
        assert!(is_alive(&s));
        s.last_seen = now_ms().saturating_sub(STALE_MS + 1);
        assert!(!is_alive(&s));
    }

    #[test]
    fn status_roundtrip() {
        let s = McpStatus {
            pid: 42,
            server_version: "1.0.0".into(),
            started_at: 1,
            last_seen: 2,
            client: Some(ClientInfo {
                name: "dsh".into(),
                version: "0.2.3".into(),
            }),
        };
        let json = serde_json::to_string(&s).unwrap();
        let back: McpStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pid, 42);
        assert_eq!(back.client.unwrap().name, "dsh");
        assert!(json.contains("\"lastSeen\""));
    }
}
