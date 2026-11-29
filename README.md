# Disk Sniffer 🔍

开源磁盘空间分析器，用 **Rust + Tauri 2 + Svelte** 构建。

![tech](https://img.shields.io/badge/Rust-Tauri%202-orange) ![license](https://img.shields.io/badge/license-MIT-green)

## 特性

- ⚡ 多线程并行扫描（jwalk），自动跳过 junction / symlink，避免环形目录死循环
- 📡 实时扫描预览：扫描进行时分块持续出现并增长（200ms 一帧），**预览跟随导航**——下钻后画面实时跟随当前视图
- 🏷️ 多标签会话：单窗口内并行扫描多个目录，后台标签显示扫描标记，关闭自动取消
- 🗺️ squarified treemap 可视化（Bruls et al. 2000 算法），布局在 Rust 侧计算，前端只负责绘制
- 🖱️ 左键单击进入下一级、右键单击返回上一级，导航历史（后退/前进 + Backspace）
- 🏷️ 多标签会话：单窗口内并行扫描多个目录，后台标签显示扫描标记，关闭自动取消
- 🧰 单排图标工具栏：重新扫描当前目录、打开所在位置、复制路径、暂停/继续、文本过滤（`*.jpg`、`>100MB`）、层级步进、可用空间与不可访问空间开关
- ⚙ 设置：实时预览开关、帧间隔、外观（颜色预设/基色/填充风格/圆角描边字号间隙），本地持久化
- ⏱ 扫描条显示预计剩余时间（按字节占比估算）
- 📁 欢迎页「自定义…」：文件夹选择对话框，选定即扫描
- 🪟 新建窗口：多窗口并行扫描，各窗口独立状态与导航
- 🕳️ 可显示「可用空间」与「不可访问空间」
- 🖥️ 原生窗口（Tauri 2 / WebView2），安装包体积小

## 架构

```
┌─────────────────────── 前端 (Svelte + Canvas) ───────────────────────┐
│  工具栏 / 面包屑 / 状态栏      treemap 绘制、悬停、下钻、右键菜单        │
└───────────────▲───────────────────────────────▲─────────────────────┘
        invoke 命令                        event 流
┌───────────────▼───────────────────────────────▼─────────────────────┐
│                         后端 (Rust / Tauri 2)                        │
│  scan.rs   并行扫描 → arena 树 + 大小聚合 → 流式进度事件               │
│  layout.rs squarified treemap 布局（嵌套递归）                        │
│  commands  list_drives / start_scan / layout_tree / node_path / …    │
└──────────────────────────────────────────────────────────────────────┘
```

树数据始终留在 Rust 侧（arena 数组，节点 id 即下标）；前端每次下钻/缩放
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

打包前建议用 `npx @tauri-apps/cli icon ./app-icon.png` 生成应用图标并填入
`src-tauri/tauri.conf.json` 的 `bundle.icon`。

## 路线图

- [ ] Windows NTFS MFT 直读（WizTree 级秒扫）
- [ ] 文件删除（回收站）
- [ ] 过滤器（按扩展名/大小高亮）
- [ ] 多语言 i18n
- [ ] 快照缓存，二次打开秒出图

## License

[MIT](./LICENSE)
