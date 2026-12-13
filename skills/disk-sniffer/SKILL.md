---
name: disk-sniffer
description: Use when the user asks about disk space usage, what is taking up space, large files or folders, cleaning up a drive, or comparing directory sizes, and the disk-sniffer MCP tools are available.
---

# Disk Sniffer（磁盘空间分析）

用 `disk-sniffer` MCP 工具分析磁盘占用。全部只读：不要尝试删除、移动或修改文件。

## 何时使用

- 用户问「磁盘满了 / 哪个目录最大 / 什么占空间 / 找大文件」
- 需要按扩展名、大小或名称定位文件
- 需要了解一个目录的占用结构

## 工作流

1. `scan_directory { path }` 扫描目标目录，拿到 `sessionId`。
   - 未完成时用 `get_scan_status { sessionId }` 轮询；不要对同一路径重复发起扫描。
   - 大卷扫描可能耗时，先告诉用户需要等待。
2. 看整体：`get_summary { sessionId }`。
3. 按需钻取：
   - `list_entries { sessionId, path, sort: "size", limit }`：列某个目录
   - `find_files { sessionId, ext: ["mp4"], minSize }`：按类型 / 大小找文件
   - `get_largest_files { sessionId, limit }`：全树最大的文件
4. 用人类可读单位汇报（自动换算 B/KB/MB/GB），给出完整路径与占比，不要直接贴原始 JSON。

## 注意

- 结果里 `truncated` 为 true 表示还有更多：缩小条件或分页再查。
- 错误消息以错误码开头（`not_found:` / `invalid_params:` / `forbidden:` / `busy:`），据此调整参数。
- 不要扫描用户没有指定的路径；不要并发发起多个大目录扫描。
- 会话数量有上限，旧会话会被淘汰；拿到结果就及时使用。
