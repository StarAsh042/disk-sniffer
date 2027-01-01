# Disk Sniffer

Disk Sniffer 是一个 Windows 桌面磁盘空间分析器：用嵌套方块图（squarified treemap）直观展示目录与文件的占用，快速定位大文件和大目录；同时内置只读 MCP 服务器，让 DSH、Claude Desktop、Cursor 等 agent 直接查询扫描结果。

![Rust](https://img.shields.io/badge/Rust-Tauri%202-orange) ![license](https://img.shields.io/badge/license-MIT-green)

## 简介

磁盘被什么占满了、哪个目录最大、有没有几十 GB 的单个文件——这些问题用资源管理器很难回答。Disk Sniffer 扫描目录树，把每一层的大小关系画成方块：面积即占比，点击方块即可进入下一级，一眼看出空间去向。

- 适合：想找出磁盘占用来源的 Windows 用户；希望让 agent 读取磁盘结构、按扩展名或大小检索文件的开发者。
- 不适合：文件恢复、磁盘清理或删除。它是**只读分析器**，不会修改、移动或删除任何文件。
- 技术栈：Rust + Tauri 2（扫描、布局、MCP），Svelte 5 + Canvas（界面）。

## 功能

- ⚡ 多线程并行扫描（jwalk），自动跳过 junction / symlink，避免环形目录死循环。
- 🗂️ NTFS MFT 直读（设置里切换引擎）：卷根秒扫整卷，失败自动回退遍历；实测 C: 全卷约 7 秒。
- 📡 实时扫描预览：扫描一开始就列出全部一级目录，分块随扫描持续增长（默认 500ms 一帧），预览跟随导航。
- 🎬 方块变化动画：帧间补间 + 新方块淡入，进入/返回层级带过渡；小方块跳过补间，避免卡顿。
- 🗺️ squarified treemap 可视化（Bruls et al. 2000）：布局在 Rust 侧计算，前端只负责绘制；标签字号随方块大小自适应。
- 🎨 三种着色方法：单色渐变 / 按深度多彩 / 自定义基色；可按后缀为图片、视频等文件类型单独配色。
- 🖱️ 左键单击进入下一级、右键单击返回上一级；导航历史（后退 / 前进 / Backspace）。
- 🏷️ 多标签会话：同一窗口并行扫描多个目录，后台标签带扫描标记，关闭时自动取消。
- 🧰 单排图标工具栏：重新扫描、打开所在位置、复制路径、暂停/继续、文本过滤（`*.jpg`、`>100MB`）、层级步进、最大文件面板、可用空间与不可访问空间开关。
- 🏆 最大文件 Top 100 面板：列出全树最大的文件，点击进入所在目录定位方块。
- 🕳️ 可显示「可用空间」与「不可访问空间」，扫描进行中即可切换；两类方块固定在每层末尾。
- ⚙ 设置：顶部分页打开；实时预览开关、帧间隔（默认 500ms）、扫描引擎（自动 / MFT / 遍历）、排除规则、着色方法、文件类型配色、MCP 接入，本地持久化。
- ⏸ 暂停扫描时仍可进入/返回上一级、切换显示开关。
- ⏱ 扫描条显示预计剩余时间（按字节占比估算）。
- 🤖 MCP 接入：内置只读 MCP 服务器，agent 可查询扫描结果；设置页支持复制接入指令、一键装进 DSH（含配套 Skill），并用指示灯查看连接状态。
- 🔄 应用内更新：设置页检查、下载、校验并安装新版本（GitHub 优先，失败后尝试镜像；默认直连，可选系统代理）。
- 🖥️ 原生窗口（Tauri 2 / WebView2），安装包体积小。

## 截图

**起始页**

![起始页：选择磁盘或自定义目录](assets/welcome.jpeg)

**扫描结果**

![扫描结果：方块图](assets/main-window.jpeg)

**设置页**

![设置页：扫描、显示、外观、文件类型配色、MCP 接入](assets/settings.jpeg)

## 前置条件

| 依赖 | 版本 | 必需 | 说明 |
|---|---|---|---|
| Windows | 10 / 11，x64 | 是 | 目前只在 Windows 11 x64 上构建与验证 |
| WebView2 Runtime | 系统自带或在线安装 | 是 | Windows 11 自带；Windows 10 可能需要安装 Evergreen Runtime |
| Node.js | 22（见 `.nvmrc`） | 开发 / 构建 | 前端依赖与 Tauri CLI |
| Rust | 1.101.0（见 `rust-toolchain.toml`），MSVC toolchain | 开发 / 构建 | 后端编译，包含 `rustfmt` 与 `clippy` |
| DSH | 0.2.x | 否 | 「一键安装到 DSH」需要 `dsh-panel`；不装仍可复制指令手动接入其他客户端 |

## 安装

从 [GitHub Releases](https://github.com/StarAsh042/disk-sniffer/releases/latest) 下载最新安装包（当前已发布 1.4.0）：

- 推荐：NSIS 安装包 `Disk.Sniffer_<版本>_x64-setup.exe`
- 可选：MSI 安装包 `Disk.Sniffer_<版本>_x64_en-US.msi`

> 安装包目前未做代码签名（Authenticode），Windows SmartScreen 可能提示「未知发布者」，选择「更多信息 → 仍要运行」。
> 卸载：Windows 设置 → 应用 → Disk Sniffer → 卸载。

从源码构建：

```powershell
npm ci
npm run tauri build
```

构建产物：

- `src-tauri\target\release\bundle\nsis\Disk Sniffer_1.4.0_x64-setup.exe`（安装包，推荐）
- `src-tauri\target\release\bundle\msi\Disk Sniffer_1.4.0_x64_en-US.msi`
- 免安装：`src-tauri\target\release\disk-sniffer.exe`（同目录有 `disk-sniffer-mcp.exe` 时才能使用 MCP 接入）

### 自动更新与回滚

- 设置页「检查更新」会读取版本清单（`latest.json`），清单使用 Ed25519 分离签名（`latest.json.sig`）校验，公钥内置在程序中；签名不匹配、来源域名不在白名单 HTTPS 列表内时不会下载或安装。
- 安装包下载到受限临时目录，文件名固定并核对清单中的 SHA-256；只有通过校验的安装包会被交给固定的安装脚本执行，不再用 `cmd /C` 拼接命令行。
- 更新失败不会自动回滚。若新版本无法启动，请从 [Releases](https://github.com/StarAsh042/disk-sniffer/releases) 重新下载旧版本安装包手动安装。
- 1.3.0 及更早版本的客户端不校验版本清单签名；升级到引入验签的版本后才会启用上述校验。

## 快速开始

桌面端（开发模式，窗口自动打开）：

```powershell
npm run tauri dev
```

在欢迎页选择磁盘（如 `C:\`）或点「自定义…」选目录，方块会随扫描增长；左键单击方块进入下一级，右键返回。停止：终端里按 `Ctrl+C`。

纯浏览器调试（Mock 数据，不需要 Rust）：

```powershell
npm run dev
```

浏览器打开 http://localhost:5173 ，界面与桌面端一致，数据为随机演示数据。

## 配置

界面内设置（工具栏齿轮按钮）保存在 WebView 的 localStorage：实时预览、帧间隔、着色方法、文件类型配色，以及 MCP 接入。MCP 相关的外部配置：

| 配置 | 位置 | 必需 | 默认值 | 说明 |
|---|---|---|---|---|
| MCP 程序 | 主程序同目录的 `disk-sniffer-mcp.exe` | 否 | 自动查找 | 可用环境变量 `DISK_SNIFFER_MCP` 指向其他路径 |
| 允许的根目录 | `%APPDATA%\disk-sniffer\mcp-roots.txt` | 否 | 无（不限制） | 一行一个根目录，空行与 `#` 注释忽略 |
| 运行状态 | `%APPDATA%\disk-sniffer\mcp-status.json` | 否 | 自动生成 | MCP 服务器心跳，设置页指示灯读取 |
| 配置目录 | `%APPDATA%\disk-sniffer` | 否 | `%APPDATA%\disk-sniffer` | 可用环境变量 `DISK_SNIFFER_CONFIG_DIR` 覆盖（便携 / 测试） |
| DSH 接入 | 设置页「一键安装到 DSH」 | 否 | 未安装 | 等价于 `dsh-panel mcp add --name disk-sniffer --stdio --command "<MCP 程序路径>" --profile desktop` |

其他客户端的 JSON 配置（如 Claude Desktop 的 `%APPDATA%\Claude\claude_desktop_config.json`）可在应用内「接入指南」里复制。

隐私与权限：程序不包含遥测或统计上报；扫描只读取本地目录与文件元数据，不修改、上传文件内容；MCP 服务器通过 stdio 只读查询扫描结果，不返回文件内容。网络访问仅用于检查更新与下载版本清单、安装包（GitHub 原始地址、CDN 与镜像）。界面设置保存在 WebView 的 localStorage，MCP 配置与心跳保存在 `%APPDATA%\disk-sniffer`。读取 NTFS MFT 需要卷句柄权限，权限不足时会自动回退到标准遍历。

## 使用

MCP 工具（全部只读，不返回文件内容）：

| 工具 | 作用 |
|---|---|
| `scan_directory` | 扫描目录，返回会话 id 与状态 |
| `get_scan_status` | 查询扫描进度 |
| `get_summary` | 总大小、文件 / 目录数、可用空间、根下最大条目 |
| `list_entries` | 列出某目录的条目（排序、分页） |
| `find_files` | 按名称通配符、后缀、大小区间查找文件 |
| `get_largest_files` | 全树里最大的文件 |

画布操作：左键单击进入下一级，右键单击返回上一级，`Backspace` 返回，`Ctrl+F` 聚焦过滤框。

## 兼容性

| 项目版本 | 平台 | 状态 |
|---|---|---|
| 1.4.0 | Windows 11 x64 | 自动化测试与 CI 构建通过，未做人工 GUI/安装验收 |
| 1.4.0 | Windows 10 x64 | 未测试 |
| 1.4.0 | macOS / Linux | 未测试（未构建） |
| 1.3.0 | Windows 11 x64 | 已测试 |
| 1.3.0 | Windows 10 x64 | 未测试 |
| 1.3.0 | macOS / Linux | 未测试（未构建） |

## 项目结构

```text
src/                  Svelte 前端（App、Canvas 绘制、浏览器 Mock）
src-tauri/src/        Rust 后端（scan / layout / state / commands / mcp）
src-tauri/src/bin/    disk-sniffer-mcp（MCP stdio 服务器）
skills/               配套 Skill（disk-sniffer/SKILL.md）
assets/               README 截图
```

## 参与开发

> **给外部贡献者的重要说明**
>
> `main` 分支受保护，且仅维护者可直接推送。
> **请向 `dev` 分支提交 Pull Request；直接向 `main` 提交的 PR 大概率不会受理。**

推荐流程：

1. Fork 本仓库到你自己账号
2. 从 `dev` 分支切出特性分支（`git checkout -b feature/xxx`）
3. 提交改动并推送到你的 Fork
4. 向本仓库的 **`dev` 分支**开 Pull Request，等待 CI 通过与合并

分支流向：`feature/xxx` → `dev`（日常集成）→ `main`（发布版本）

提交 PR 前请在本地运行：

- 根目录：`npm ci`、`npm run check`、`npm run build`、`node scripts/check-versions.mjs`
- `src-tauri`：`cargo fmt --all --check`、`cargo clippy --all-targets --locked -- -D warnings`、`cargo test --all --locked`

CI 的唯一必需检查名为 `ci`，覆盖前端检查、Rust 格式 / clippy / 测试、Tauri 构建与依赖审计。

## 文档

- [CHANGELOG](CHANGELOG.md)
- [LICENSE](LICENSE)

## 许可证

MIT，见 [LICENSE](LICENSE)。
