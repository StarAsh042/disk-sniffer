//! MCP stdio 集成测试：启动真实的 disk-sniffer-mcp 子进程，走一遍
//! initialize → initialized → tools/list → scan_directory → get_largest_files。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    config_dir: std::path::PathBuf,
}

impl Client {
    fn start(config_dir: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_disk-sniffer-mcp"))
            .env("DISK_SNIFFER_CONFIG_DIR", config_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("启动 MCP 服务器");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
            config_dir: config_dir.to_path_buf(),
        }
    }

    fn send(&mut self, msg: Value) {
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// 读一条指定 id 的响应；跳过服务器通知。
    fn response(&mut self, id: u64) -> Value {
        loop {
            let mut line = String::new();
            let n = self.stdout.read_line(&mut line).unwrap();
            assert!(n > 0, "服务器提前关闭了 stdout（等待 id={id}）");
            let v: Value = serde_json::from_str(&line)
                .unwrap_or_else(|e| panic!("非 JSON-RPC 输出: {line:?} ({e})"));
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                return v;
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn stdio_handshake_lists_and_calls_tools() {
    let config_dir = std::env::temp_dir().join("disk-sniffer-mcp-stdio-config");
    let _ = std::fs::remove_dir_all(&config_dir);
    let mut c = Client::start(&config_dir);

    c.send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "mcp-test", "version": "0.1" }
        }
    }));
    let init = c.response(1);
    assert_eq!(init["result"]["serverInfo"]["name"], "disk-sniffer");
    assert!(
        init["result"]["capabilities"]["tools"].is_object(),
        "应声明 tools 能力: {init}"
    );

    c.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    c.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let list = c.response(2);
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .expect("tools 应为数组")
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for expected in [
        "scan_directory",
        "get_scan_status",
        "get_summary",
        "list_entries",
        "find_files",
        "get_largest_files",
    ] {
        assert!(names.contains(&expected), "缺少工具 {expected}: {names:?}");
    }

    // 临时 fixture：根下 5000 字节文件 + 子目录里 100 字节文件
    let root = std::env::temp_dir().join("disk-sniffer-mcp-stdio");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("big.bin"), vec![0u8; 5000]).unwrap();
    std::fs::write(root.join("sub").join("small.txt"), vec![0u8; 100]).unwrap();

    c.send(json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": { "name": "scan_directory", "arguments": { "path": root.to_string_lossy() } }
    }));
    let scan = c.response(3);
    assert_ne!(
        scan["result"]["isError"], true,
        "scan_directory 出错: {scan}"
    );
    let scanned = &scan["result"]["structuredContent"];
    let session = scanned["sessionId"].as_str().expect("sessionId");
    assert_eq!(scanned["state"], "done");
    assert_eq!(scanned["totalSize"], 5100);

    c.send(json!({
        "jsonrpc": "2.0", "id": 4, "method": "tools/call",
        "params": { "name": "get_largest_files", "arguments": { "sessionId": session, "limit": 1 } }
    }));
    let top = c.response(4);
    assert_ne!(
        top["result"]["isError"], true,
        "get_largest_files 出错: {top}"
    );
    let first = &top["result"]["structuredContent"]["files"][0];
    assert_eq!(first["name"], "big.bin");
    assert_eq!(first["size"], 5000);

    // 错误路径：未知会话返回工具错误而不是崩溃
    c.send(json!({
        "jsonrpc": "2.0", "id": 5, "method": "tools/call",
        "params": { "name": "get_summary", "arguments": { "sessionId": "nope" } }
    }));
    let err = c.response(5);
    assert_eq!(
        err["result"]["isError"], true,
        "未知会话应返回工具错误: {err}"
    );

    // 连接指示灯的数据源：状态心跳文件应存在、新鲜，并记录握手客户端
    let status_file = c.config_dir.join("mcp-status.json");
    let mut status: Option<Value> = None;
    for _ in 0..40 {
        status = std::fs::read_to_string(&status_file)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok());
        if status
            .as_ref()
            .is_some_and(|s| s["client"]["name"] == "mcp-test")
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let status = status.expect("MCP 状态心跳文件应存在");
    assert_eq!(
        status["client"]["name"], "mcp-test",
        "应记录握手客户端: {status}"
    );
    assert_eq!(status["client"]["version"], "0.1");
    assert!(status["lastSeen"].as_u64().unwrap() > 0);

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&config_dir);
}
