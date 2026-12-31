//! 应用内更新：检查（GitHub 优先，失败后逐个尝试镜像）、下载、校验、静默安装并重启。
//!
//! 版本清单是仓库 main 分支的 `latest.json`；安装包下载同样先试 GitHub 原地址，
//! 不通再按 `DOWNLOAD_MIRRORS` 顺序加前缀尝试。默认强制直连（忽略系统代理），
//! 设置页勾选「使用系统代理」后才走代理。

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 版本清单地址（按顺序尝试：GitHub 原始地址优先，其后为国内镜像）。
const UPDATE_JSON_SOURCES: &[&str] = &[
    "https://raw.githubusercontent.com/StarAsh042/disk-sniffer/main/latest.json",
    "https://cdn.jsdelivr.net/gh/StarAsh042/disk-sniffer@main/latest.json",
];

/// 安装包下载镜像前缀（GitHub 原地址永远先试；这些只是备用）。
const DOWNLOAD_MIRRORS: &[&str] = &["https://ghproxy.net/", "https://gh-proxy.com/"];

/// 版本清单（latest.json）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    pub assets: Vec<ManifestAsset>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestAsset {
    pub name: String,
    pub url: String,
    pub sha256: String,
}

/// 检查更新的结果（None = 已是最新）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current: String,
    pub version: String,
    pub notes: String,
    pub url: String,
    pub sha256: String,
    pub asset_name: String,
    /// 清单实际来自哪里（排查用）
    pub source: String,
}

fn hidden_cmd() -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = std::process::Command::new("cmd");
        c.creation_flags(CREATE_NO_WINDOW);
        c
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("sh")
    }
}

fn client(use_proxy: bool) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("DiskSniffer/", env!("CARGO_PKG_VERSION")));
    // 默认强制直连：不受系统 / 环境代理影响
    if !use_proxy {
        b = b.no_proxy();
    }
    b.build().map_err(|e| format!("创建 HTTP 客户端失败：{e}"))
}

/// 数字版本比较：1.2.10 > 1.2.9，忽略前缀 v 和后缀。
fn parse_ver(v: &str) -> Vec<u64> {
    v.trim_start_matches(['v', 'V'])
        .split(['.', '-', '+'])
        .map(|p| p.parse::<u64>().unwrap_or(0))
        .collect()
}

fn version_newer(candidate: &str, current: &str) -> bool {
    let mut a = parse_ver(candidate);
    let mut b = parse_ver(current);
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a > b
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 按顺序拉取版本清单，返回第一个成功的（附带来源地址）。
async fn fetch_manifest(client: &reqwest::Client) -> Result<(Manifest, String), String> {
    let mut errors = Vec::new();
    for source in UPDATE_JSON_SOURCES {
        match client.get(*source).send().await {
            Ok(r) if r.status().is_success() => match r.json::<Manifest>().await {
                Ok(m) => return Ok((m, (*source).to_string())),
                Err(e) => errors.push(format!("{source} 解析失败：{e}")),
            },
            Ok(r) => errors.push(format!("{source}：HTTP {}", r.status())),
            Err(e) => errors.push(format!("{source}：{e}")),
        }
    }
    Err(format!("所有更新源都不可用：{}", errors.join("；")))
}

#[tauri::command]
pub async fn check_update(use_proxy: bool) -> Result<Option<UpdateInfo>, String> {
    let client = client(use_proxy)?;
    let (m, source) = fetch_manifest(&client).await?;
    let current = env!("CARGO_PKG_VERSION").to_string();
    if !version_newer(&m.version, &current) {
        return Ok(None);
    }
    // 优先 NSIS 安装包，其次 MSI
    let asset = m
        .assets
        .iter()
        .find(|a| a.name.to_lowercase().ends_with("setup.exe"))
        .or_else(|| {
            m.assets
                .iter()
                .find(|a| a.name.to_lowercase().ends_with(".msi"))
        })
        .or_else(|| m.assets.first())
        .ok_or("版本清单里没有安装包")?
        .clone();
    Ok(Some(UpdateInfo {
        current,
        version: m.version,
        notes: m.notes,
        url: asset.url,
        sha256: asset.sha256,
        asset_name: asset.name,
        source,
    }))
}

#[tauri::command]
pub async fn download_update(
    url: String,
    sha256: String,
    name: String,
    use_proxy: bool,
) -> Result<String, String> {
    let client = client(use_proxy)?;
    let dir = std::env::temp_dir().join("disk-sniffer-update");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let path = dir.join(name);
    let mut errors = Vec::new();
    let mut candidates = vec![url.clone()];
    candidates.extend(DOWNLOAD_MIRRORS.iter().map(|m| format!("{m}{url}")));
    for candidate in candidates {
        match client.get(&candidate).send().await {
            Ok(r) if r.status().is_success() => match r.bytes().await {
                Ok(bytes) => {
                    let actual = sha256_hex(&bytes);
                    if actual != sha256.to_lowercase() {
                        errors.push(format!(
                            "{candidate}：校验失败（期望 {sha256}，实际 {actual}）"
                        ));
                        continue;
                    }
                    std::fs::write(&path, &bytes).map_err(|e| format!("写入安装包失败：{e}"))?;
                    return Ok(path.to_string_lossy().into_owned());
                }
                Err(e) => errors.push(format!("{candidate}：读取失败 {e}")),
            },
            Ok(r) => errors.push(format!("{candidate}：HTTP {}", r.status())),
            Err(e) => errors.push(format!("{candidate}：{e}")),
        }
    }
    Err(format!("下载失败：{}", errors.join("；")))
}

/// 静默安装 → 删除安装包 → 重启应用；本进程随即退出。
#[tauri::command]
pub fn install_update(path: String) -> Result<(), String> {
    #[cfg(not(windows))]
    {
        let _ = path;
        return Err("仅支持 Windows".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let installer = PathBuf::from(&path);
        if !installer.is_file() {
            return Err(format!("安装包不存在：{path}"));
        }
        let exe = std::env::current_exe().map_err(|e| format!("获取程序路径失败：{e}"))?;
        // 等本进程退出（释放 exe 占用）→ 静默安装 → 删除安装包 → 重启
        let cmd = format!(
            "ping -n 3 127.0.0.1 >nul & \"{installer}\" /S & del /f /q \"{installer}\" & start \"\" \"{exe}\"",
            installer = installer.display(),
            exe = exe.display()
        );
        hidden_cmd()
            .arg("/C")
            .raw_arg(cmd)
            .spawn()
            .map_err(|e| format!("无法启动安装程序：{e}"))?;
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(version_newer("1.2.1", "1.2.0"));
        assert!(version_newer("1.10.0", "1.9.9"));
        assert!(version_newer("v2.0.0", "1.99.99"));
        assert!(!version_newer("1.2.0", "1.2.0"));
        assert!(!version_newer("1.2.0", "1.2.1"));
        assert!(!version_newer("0.9.0", "1.0.0"));
    }

    #[test]
    fn sha256_matches_known_value() {
        // "abc" 的 SHA-256
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
