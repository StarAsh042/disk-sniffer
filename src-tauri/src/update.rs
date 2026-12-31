//! 应用内更新：检查（签名清单，GitHub 优先，失败后逐个尝试镜像）、下载、校验、登记、静默安装并重启。
//!
//! 版本清单是仓库 main 分支的 `latest.json`，同目录 `latest.json.sig` 为其 Ed25519 分离签名
//! （64 字节签名的 128 位小写十六进制，签名对象是 `latest.json` 原始字节）。客户端用内置公钥验签，
//! 验签失败或不支持的下载源一律拒绝。默认强制直连（忽略系统代理），设置页勾选「使用系统代理」后才走代理。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 版本清单地址（按顺序尝试：GitHub 原始地址优先，其后为国内镜像）。
const UPDATE_JSON_SOURCES: &[&str] = &[
    "https://raw.githubusercontent.com/StarAsh042/disk-sniffer/main/latest.json",
    "https://cdn.jsdelivr.net/gh/StarAsh042/disk-sniffer@main/latest.json",
];

/// 允许拉取清单与签名的主机（必须 https）。
const ALLOWED_MANIFEST_HOSTS: &[&str] = &["raw.githubusercontent.com", "cdn.jsdelivr.net"];

/// 允许从清单中引用的资产主机（必须 https）。
const ALLOWED_ASSET_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// 安装包下载镜像前缀（GitHub 原地址永远先试；这些只是备用）。
const DOWNLOAD_MIRRORS: &[&str] = &["https://ghproxy.net/", "https://gh-proxy.com/"];

/// 允许实际下载的主机：资产主机 + 镜像主机（必须 https）。
const ALLOWED_DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "ghproxy.net",
    "gh-proxy.com",
];

/// 清单签名公钥（Ed25519，32 字节十六进制）。
/// 密钥 id：prod-2026-12-31。轮换：用 `scripts/release-meta.mjs keygen` 生成新密钥对，
/// 把新公钥替换到这里并发布新版本，再在 GitHub Secrets 更新 `MANIFEST_SIGNING_KEY`。
const MANIFEST_PUBLIC_KEY_HEX: &str =
    "56961641ef30247997c8fc8e77e0fb120de30d4478a697890ae0c3423e8d8484";

/// 下载落盘的固定文件名（不采用清单里的 name）。
const INSTALLER_FILE_NAME: &str = "disk-sniffer-setup.exe";
const INSTALLER_SCRIPT_NAME: &str = "run-install.cmd";

/// 静默安装辅助脚本：内容固定，不插入任何外部字符串；路径通过环境变量传入。
const INSTALLER_SCRIPT: &str = "@echo off\r\nping -n 3 127.0.0.1 >nul\r\n\"%DSI_INSTALLER%\" /S\r\ndel /f /q \"%DSI_INSTALLER%\"\r\nstart \"\" \"%DSI_EXE%\"\r\n";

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

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let t = s.trim();
    if t.len() % 2 != 0 {
        return None;
    }
    let bytes = t.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
        i += 2;
    }
    Some(out)
}

/// 只接受 https 且主机在白名单内的 URL；拒绝带用户名/密码的 URL。
fn validate_https_url(url: &str, allowed_hosts: &[&str]) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| format!("URL 解析失败：{e}"))?;
    if parsed.scheme() != "https" {
        return Err("只允许 https 地址".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URL 不允许携带凭据".into());
    }
    let host = parsed.host_str().ok_or("URL 缺少主机")?;
    if !allowed_hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
        return Err(format!("主机不在白名单内：{host}"));
    }
    Ok(())
}

fn validate_sha256(s: &str) -> Result<(), String> {
    let t = s.trim();
    if t.len() != 64 || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("sha256 不是 64 位十六进制".into());
    }
    Ok(())
}

/// 资产文件名必须是单个 `*setup.exe` 文件名，不含路径分隔符与 `..`。
fn validate_asset_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 128 {
        return Err("文件名为空或过长".into());
    }
    if name.contains('/') || name.contains('\\') || name.contains(':') || name.contains("..") {
        return Err("文件名包含路径成分".into());
    }
    if name
        .chars()
        .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' ')))
    {
        return Err("文件名包含不允许的字符".into());
    }
    if !name.to_lowercase().ends_with("setup.exe") {
        return Err("只接受 setup.exe 安装包".into());
    }
    Ok(())
}

/// 用给定公钥校验清单签名的十六进制文本。
fn verify_signature_with_key(
    public_key_hex: &str,
    manifest_bytes: &[u8],
    sig_hex: &str,
) -> Result<(), String> {
    let key = hex_decode(public_key_hex).ok_or("内置公钥格式无效")?;
    if key.len() != 32 {
        return Err("内置公钥长度无效".into());
    }
    let sig = hex_decode(sig_hex).ok_or("签名格式无效")?;
    if sig.len() != 64 {
        return Err("签名长度无效".into());
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &key)
        .verify(manifest_bytes, &sig)
        .map_err(|_| "清单签名校验失败".to_string())
}

fn verify_manifest_signature(manifest_bytes: &[u8], sig_hex: &str) -> Result<(), String> {
    verify_signature_with_key(MANIFEST_PUBLIC_KEY_HEX, manifest_bytes, sig_hex)
}

/// 从清单中选出唯一允许的 NSIS 安装包并校验其字段。
fn select_asset(m: &Manifest) -> Result<ManifestAsset, String> {
    let asset = m
        .assets
        .iter()
        .find(|a| a.name.to_lowercase().ends_with("setup.exe"))
        .ok_or("版本清单里没有可用的 NSIS 安装包")?
        .clone();
    validate_asset_name(&asset.name).map_err(|e| format!("清单资产名无效：{e}"))?;
    validate_https_url(&asset.url, ALLOWED_ASSET_HOSTS)
        .map_err(|e| format!("清单资产地址无效：{e}"))?;
    validate_sha256(&asset.sha256)?;
    Ok(asset)
}

/// 已验证安装包登记表：键为规范化路径，值为已校验的 sha256。
static VERIFIED_INSTALLERS: OnceLock<Mutex<HashMap<PathBuf, String>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<PathBuf, String>> {
    VERIFIED_INSTALLERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_verified(path: &Path, sha256: &str) -> Result<(), String> {
    let canonical = std::fs::canonicalize(path).map_err(|e| format!("安装包路径无效：{e}"))?;
    registry()
        .lock()
        .map_err(|_| "校验登记表锁定失败".to_string())?
        .insert(canonical, sha256.to_string());
    Ok(())
}

/// 取走登记条目（一次性）：路径必须已登记。
fn take_verified(path: &Path) -> bool {
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return false;
    };
    match registry().lock() {
        Ok(mut map) => map.remove(&canonical).is_some(),
        Err(_) => false,
    }
}

async fn fetch_bytes(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    match client.get(url).send().await {
        Ok(r) if r.status().is_success() => match r.bytes().await {
            Ok(b) => Ok(b.to_vec()),
            Err(e) => Err(format!("{url}：读取失败 {e}")),
        },
        Ok(r) => Err(format!("{url}：HTTP {}", r.status())),
        Err(e) => Err(format!("{url}：{e}")),
    }
}

/// 按顺序拉取版本清单与签名，验签通过后才解析，返回第一个成功的（附带来源地址）。
async fn fetch_manifest(client: &reqwest::Client) -> Result<(Manifest, String), String> {
    let mut errors = Vec::new();
    for source in UPDATE_JSON_SOURCES {
        if let Err(e) = validate_https_url(source, ALLOWED_MANIFEST_HOSTS) {
            errors.push(format!("{source}：{e}"));
            continue;
        }
        let manifest_bytes = match fetch_bytes(client, source).await {
            Ok(b) => b,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        let sig_url = format!("{source}.sig");
        let sig_bytes = match fetch_bytes(client, &sig_url).await {
            Ok(b) => b,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        let sig_text = match std::str::from_utf8(&sig_bytes) {
            Ok(s) => s,
            Err(_) => {
                errors.push(format!("{sig_url}：签名不是 UTF-8"));
                continue;
            }
        };
        if let Err(e) = verify_manifest_signature(&manifest_bytes, sig_text) {
            errors.push(format!("{source}：{e}"));
            continue;
        }
        match serde_json::from_slice::<Manifest>(&manifest_bytes) {
            Ok(m) => return Ok((m, (*source).to_string())),
            Err(e) => errors.push(format!("{source} 解析失败：{e}")),
        }
    }
    Err(format!(
        "所有更新源都不可用或校验失败：{}",
        errors.join("；")
    ))
}

#[tauri::command]
pub async fn check_update(use_proxy: bool) -> Result<Option<UpdateInfo>, String> {
    let client = client(use_proxy)?;
    let (m, source) = fetch_manifest(&client).await?;
    if !validate_semverish(&m.version) {
        return Err(format!("版本清单版本号无效：{}", m.version));
    }
    let current = env!("CARGO_PKG_VERSION").to_string();
    if !version_newer(&m.version, &current) {
        return Ok(None);
    }
    let asset = select_asset(&m)?;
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

/// 版本号只允许数字、点、连字符、加号与 v 前缀。
fn validate_semverish(v: &str) -> bool {
    let t = v.trim();
    !t.is_empty()
        && t.len() <= 64
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

#[tauri::command]
pub async fn download_update(
    url: String,
    sha256: String,
    name: String,
    use_proxy: bool,
) -> Result<String, String> {
    validate_https_url(&url, ALLOWED_ASSET_HOSTS).map_err(|e| format!("下载地址无效：{e}"))?;
    validate_asset_name(&name)?;
    validate_sha256(&sha256)?;
    let expected = sha256.trim().to_lowercase();
    let client = client(use_proxy)?;
    let dir = std::env::temp_dir().join("disk-sniffer-update");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let path = dir.join(INSTALLER_FILE_NAME);
    let tmp = dir.join(format!("{INSTALLER_FILE_NAME}.part"));
    let mut errors = Vec::new();
    let mut candidates = vec![url.clone()];
    candidates.extend(DOWNLOAD_MIRRORS.iter().map(|m| format!("{m}{url}")));
    for candidate in candidates {
        if let Err(e) = validate_https_url(&candidate, ALLOWED_DOWNLOAD_HOSTS) {
            errors.push(format!("{candidate}：{e}"));
            continue;
        }
        match client.get(&candidate).send().await {
            Ok(r) if r.status().is_success() => match r.bytes().await {
                Ok(bytes) => {
                    let actual = sha256_hex(&bytes);
                    if actual != expected {
                        errors.push(format!(
                            "下载内容校验失败（期望 {expected}，实际 {actual}）"
                        ));
                        continue;
                    }
                    if let Err(e) = std::fs::write(&tmp, &bytes) {
                        errors.push(format!("写入临时安装包失败：{e}"));
                        continue;
                    }
                    std::fs::rename(&tmp, &path).map_err(|e| format!("落盘安装包失败：{e}"))?;
                    register_verified(&path, &expected)?;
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
/// 只接受本次会话中通过 sha256 校验并登记的安装包路径（一次性）。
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
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let installer = PathBuf::from(&path);
        if !take_verified(&installer) {
            return Err("安装包未通过校验或已被使用".into());
        }
        if !installer.is_file() {
            return Err(format!("安装包不存在：{path}"));
        }
        let dir = installer.parent().ok_or("安装包路径无效")?;
        let script = dir.join(INSTALLER_SCRIPT_NAME);
        std::fs::write(&script, INSTALLER_SCRIPT).map_err(|e| format!("写入安装脚本失败：{e}"))?;
        let exe = std::env::current_exe().map_err(|e| format!("获取程序路径失败：{e}"))?;
        let mut cmd = std::process::Command::new("cmd");
        cmd.arg("/C")
            .args(["call", INSTALLER_SCRIPT_NAME])
            .current_dir(dir)
            .env("DSI_INSTALLER", &installer)
            .env("DSI_EXE", &exe)
            .creation_flags(CREATE_NO_WINDOW);
        cmd.spawn().map_err(|e| format!("无法启动安装程序：{e}"))?;
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_PUBLIC_KEY_HEX: &str =
        "18d0a099cfa12343d4be5ca82918703a4bacebeee5bc9d4d2c85fee6f46312f2";
    const TEST_MANIFEST: &[u8] = b"{\"version\":\"9.9.9\",\"notes\":\"test\",\"assets\":[]}";
    const TEST_SIGNATURE_HEX: &str = "bcea981a888845fe905719ce1cc02993989bc5a74bc0e35b303d921563b29b65b2fe955ef630103d27ea5df6fa68ba0eb980dc8a7e6b0381d3821503ab0ae509";

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("disk-sniffer-audit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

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
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn signature_accepts_signed_manifest_and_rejects_tampering() {
        verify_signature_with_key(TEST_PUBLIC_KEY_HEX, TEST_MANIFEST, TEST_SIGNATURE_HEX)
            .expect("合法签名应通过");
        let mut tampered = TEST_MANIFEST.to_vec();
        tampered.push(b' ');
        assert!(
            verify_signature_with_key(TEST_PUBLIC_KEY_HEX, &tampered, TEST_SIGNATURE_HEX).is_err()
        );
        let bad = TEST_SIGNATURE_HEX.replace('b', "c");
        assert!(verify_signature_with_key(TEST_PUBLIC_KEY_HEX, TEST_MANIFEST, &bad).is_err());
    }

    #[test]
    fn signature_rejects_malformed_hex_and_key() {
        assert!(verify_signature_with_key(TEST_PUBLIC_KEY_HEX, TEST_MANIFEST, "abc").is_err());
        assert!(verify_signature_with_key(TEST_PUBLIC_KEY_HEX, TEST_MANIFEST, "zz").is_err());
        assert!(verify_signature_with_key("0011", TEST_MANIFEST, TEST_SIGNATURE_HEX).is_err());
        assert!(
            verify_manifest_signature(TEST_MANIFEST, TEST_SIGNATURE_HEX).is_err(),
            "测试签名不应通过生产公钥"
        );
    }

    #[test]
    fn manifest_math_parses_ring_constant() {
        let key = hex_decode(MANIFEST_PUBLIC_KEY_HEX).expect("生产公钥应为合法十六进制");
        assert_eq!(key.len(), 32);
    }

    #[test]
    fn asset_name_validation() {
        assert!(validate_asset_name("Disk.Sniffer_1.3.0_x64-setup.exe").is_ok());
        for bad in [
            "",
            "..\\evil-setup.exe",
            "a/b-setup.exe",
            "evil.cmd",
            "x&y-setup.exe",
            "setup.exe..exe",
        ] {
            assert!(validate_asset_name(bad).is_err(), "应拒绝：{bad}");
        }
    }

    #[test]
    fn url_allowlist_validation() {
        assert!(validate_https_url(
            "https://github.com/a/b/releases/download/v1/x-setup.exe",
            ALLOWED_ASSET_HOSTS
        )
        .is_ok());
        assert!(
            validate_https_url("http://github.com/a/b/x-setup.exe", ALLOWED_ASSET_HOSTS).is_err()
        );
        assert!(
            validate_https_url("https://evil.example/a-setup.exe", ALLOWED_ASSET_HOSTS).is_err()
        );
        assert!(validate_https_url("https://user:pass@github.com/x", ALLOWED_ASSET_HOSTS).is_err());
        assert!(validate_https_url(
            "https://raw.githubusercontent.com/StarAsh042/disk-sniffer/main/latest.json",
            ALLOWED_MANIFEST_HOSTS
        )
        .is_ok());
        assert!(validate_https_url(
            "https://ghproxy.net/https://github.com/x",
            ALLOWED_DOWNLOAD_HOSTS
        )
        .is_ok());
    }

    #[test]
    fn manifest_asset_selection_requires_setup_exe_and_valid_sha() {
        let good = Manifest {
            version: "1.3.0".into(),
            notes: String::new(),
            assets: vec![ManifestAsset {
                name: "Disk Sniffer_1.3.0_x64-setup.exe".into(),
                url: "https://github.com/StarAsh042/disk-sniffer/releases/download/v1.3.0/Disk-Sniffer_1.3.0_x64-setup.exe".into(),
                sha256: "a".repeat(64),
            }],
        };
        assert!(select_asset(&good).is_ok());
        let msi_only = Manifest {
            assets: vec![ManifestAsset {
                name: "Disk Sniffer_1.3.0_x64_en-US.msi".into(),
                url: "https://github.com/StarAsh042/disk-sniffer/releases/download/v1.3.0/x.msi"
                    .into(),
                sha256: "a".repeat(64),
            }],
            ..good.clone()
        };
        assert!(select_asset(&msi_only).is_err());
        let bad_sha = Manifest {
            assets: vec![ManifestAsset {
                sha256: "xyz".into(),
                ..good.assets[0].clone()
            }],
            ..good.clone()
        };
        assert!(select_asset(&bad_sha).is_err());
    }

    #[test]
    fn verified_installer_registry_is_one_time() {
        let dir = temp_dir("registry");
        let file = dir.join(INSTALLER_FILE_NAME);
        std::fs::write(&file, b"stub").unwrap();
        assert!(!take_verified(&file), "未登记路径必须被拒绝");
        register_verified(&file, &"a".repeat(64)).unwrap();
        assert!(take_verified(&file), "已登记路径第一次应通过");
        assert!(!take_verified(&file), "已登记路径第二次必须被拒绝");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installer_script_is_fixed_and_uses_env_vars() {
        assert!(INSTALLER_SCRIPT.contains("%DSI_INSTALLER%"));
        assert!(INSTALLER_SCRIPT.contains("%DSI_EXE%"));
        assert!(!INSTALLER_SCRIPT.contains("set ") && INSTALLER_SCRIPT.starts_with("@echo off"));
        assert!(INSTALLER_SCRIPT.contains("/S"));
        assert!(!INSTALLER_FILE_NAME.contains('/') && !INSTALLER_FILE_NAME.contains('\\'));
    }
}
