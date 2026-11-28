# Changelog

本项目所有显著变更都将记录在本文件中。

格式基于 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本 2.0.0](https://semver.org/lang/zh-CN/)。

## [Unreleased]

## [0.2.0] - 2026-11-29

### Added
- **扫描过程实时预览**：扫描进行时主画布每 200ms 呈现顶层分块（前 3 层、≤ 2000 矩形），块随进度持续出现与增长，大小以「≥」标注为已扫描下界；完成后无缝切换完整视图
- 视口尺寸自动同步（`set_viewport`），实时布局按实际窗口内容区计算
- 浏览器 Mock 模式同步模拟实时预览帧
- 基准护栏：百万节点合成树下，单帧布局 2.3ms、单帧 JSON 211KB（`cargo test -- --ignored`）

### Changed
- 目录大小改为文件入树时沿父链增量聚合（替代扫描完成后的整体聚合，两者结果一致）

## [0.1.0] - 2026-11-28

### Added
- 首个可用版本（MVP）：Rust + Tauri 2 + Svelte 5 的磁盘空间分析器
- 多线程并行目录扫描（jwalk），自动跳过 junction / symlink，避免环形目录死循环
- Rust 侧 squarified treemap 嵌套布局（Bruls et al. 2000），树数据常驻后端，前端按需获取矩形列表
- Canvas 渲染：按深度配色、悬停高亮、tooltip（大小 / 占父目录比例 / 完整路径）
- 导航：双击目录下钻，面包屑、↑ 按钮与 Esc 返回上级
- 右键菜单：进入目录、在资源管理器中显示、复制路径
- 磁盘快捷选择、流式扫描进度显示（200ms 节流）、扫描取消
- 浏览器 Mock 模式：无 Tauri 后端时可直接在浏览器调试 UI
- 单元测试：treemap 覆盖面积 / 越界、零大小条目、大小聚合

### Fixed
- 条件渲染行导致 footer 覆盖主区域（grid 布局改为 flex 列方向）
- Windows 窗口图标资源加载失败（改用官方 tauri icon 从 SVG 矢量源图生成全套图标）
