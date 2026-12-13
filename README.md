# Disk Sniffer 🔍

开源磁盘空间分析器，用 **Rust + Tauri 2 + Svelte** 构建。

![tech](https://img.shields.io/badge/Rust-Tauri%202-orange) ![license](https://img.shields.io/badge/license-MIT-green)

## 特性

- ⚡ 多线程并行扫描（jwalk），自动跳过 junction / symlink，避免环形目录死循环
- 📡 实时扫描预览：扫描一开始就给出全部一级目录，分块随扫描持续增长（200ms 一帧），**预览跟随导航**——进入下一级后画面实时跟随当前视图
- 🎬 方块变化动画：帧间 150ms 补间 + 新方块淡入；进入/返回层级带 120ms 过渡（遵循系统「减少动态效果」偏好）
- 🗺️ squarified treemap 可视化（Bruls et al. 2000 算法），布局在 Rust 侧计算，前端只负责绘制；标签字号随方块大小自适应
- 🎨 三种着色方法：单色渐变（明度随大小变化）/ 按深度多彩 / 自定义基色；还可为图片、视频等文件类型单独配色（按后缀匹配，方形选色器取色）
- 🖱️ 左键单击进入下一级、右键单击返回上一级，导航历史（后退/前进 + Backspace）
- 🏷️ 多标签会话：单窗口内并行扫描多个目录，后台标签显示扫描标记，关闭自动取消
- 🧰 单排图标工具栏：重新扫描当前目录、打开所在位置、复制路径、暂停/继续、文本过滤（`*.jpg`、`>100MB`）、层级步进、可用空间与不可访问空间开关
- ⚙ 设置：实时预览开关、帧间隔、着色方法、文件类型配色，本地持久化
- ⏸ 暂停扫描时仍可进入/返回上一级、切换显示开关
- ⏱ 扫描条显示预计剩余时间（按字节占比估算）
- 📁 欢迎页「自定义…」：文件夹选择对话框，选定即扫描
- 🕳️ 可显示「可用空间」与「不可访问空间」，扫描进行中即可切换；两类方块固定排在每层末尾，不抢普通条目的位置
- 🤖 MCP 接入：内置 `disk-sniffer-mcp` 服务器，agent（DSH / Claude Desktop / Cursor）可直接查询扫描结果；设置页可复制接入指令、一键装进 DSH，并用指示灯查看连接状态；附配套 Skill（可复制或一键装进 DSH）
- 🖥️ 原生窗口（Tauri 2 / WebView2），安装包体积小

## 架构

```
┌─────────────────────── 前端 (Svelte + Canvas) ───────────────────────┐
│  工具栏 / 面包屑 / 状态栏      treemap 绘制、悬停、进入下一级            │
└───────────────────────▲───────────────────────▲─────────────────────┘
        invoke 命令                        event 流
┌───────────────────────▼───────────────────────▼─────────────────────┐
│                         后端 (Rust / Tauri 2)                        │
│  scan.rs   并行扫描 → arena 树 + 大小聚合 → 流式进度事件               │
│  layout.rs squarified treemap 布局（嵌套递归）                        │
│  commands  list_drives / start_scan / layout_tree / node_path / …    │
└──────────────────────────────────────────────────────────────────────┘
```

树数据始终留在 Rust 侧（arena 数组，节点 id 即下标）；前端每次进入下一级或调整层级
调用 `layout_tree(root_id, w, h, depth)` 获取矩形列表，天然支持超大目录。

## 开发

```bash
npm install          # 前端依赖
npm run tauri dev    # 启动桌面应用（首次编译 Rust 需几分钟）
npm run dev          # 纯浏览器调试 UI（自动使用 Mock 数据，无需 Rust）
npm run check        # svelte-check 类型检查
cargo test           # 布局/聚合算法单元测试（在 src-tauri 下执行）
```

依赖要求：Rust (MSVC toolchain) + Node.js ≥ 18 + WebView2（Win11 自带）。

## MCP 接入

安装包附带 `disk-sniffer-mcp.exe`（与主程序同目录）：只读 MCP stdio 服务器，提供
`scan_directory`、`get_scan_status`、`get_summary`、`list_entries`、`find_files`、
`get_largest_files` 六个工具。

DSH（应用内设置页有「一键安装到 DSH」，会自动定位路径）：

```bash
dsh-panel mcp add --name disk-sniffer --stdio --command "C:\Program Files\Disk Sniffer\disk-sniffer-mcp.exe" --profile desktop
```

Claude Desktop（`%APPDATA%\Claude\claude_desktop_config.json`）：

```json
{
  "mcpServers": {
    "disk-sniffer": {
      "command": "C:\\Program Files\\Disk Sniffer\\disk-sniffer-mcp.exe",
      "args": []
    }
  }
}
```

其它兼容 `mcpServers` 的客户端（Cursor 等）写法相同。服务器只返回元数据，不读文件内容、
不写文件；数据不出本机。

## 图标

`src-tauri/icons/app-icon.svg` 是唯一的矢量源图。OS 图标接口只认预渲染位图，
各平台所需的多尺寸位图由官方 CLI 从 SVG 生成：

```bash
npx @tauri-apps/cli icon src-tauri/icons/app-icon.svg
```

商店/移动端图标（Square*、StoreLogo、android/、ios/）桌面项目用不到，
已加入 `.gitignore`，重新生成后也不会进入版本控制。

## 打包

```bash
npm run tauri build
```

## 路线图

- [ ] Windows NTFS MFT 直读（WizTree 级秒扫）
- [ ] 文件删除（回收站）
- [ ] 过滤器（按扩展名/大小高亮）
- [ ] 多语言 i18n
- [ ] 快照缓存，二次打开秒出图

## License

[MIT](./LICENSE)
