# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

> **先读 [AGENTS.md](AGENTS.md)（工程交接简报）。** 它记录了当前状态、全部已知坑（§7）、
> 设计决策（§10）、自动化验证的局限（§9）与维护要求（§15）。本文件只是快启动入口，
> 理由都在 AGENTS.md 里；两者冲突时以 AGENTS.md 为准。改完项目要同步维护它。

## 这是什么

Windows 桌面壁纸播放器（Windows 11）：每块显示器独立轮播自己的图片播放列表。
Tauri 2 + Rust + React 19 + Tailwind 4，中文界面，便携分发
（`release\WindowsWallPaper\` 整个拷走即用）。只有图片，没有视频。

## 常用命令

```powershell
bun install                    # 前端依赖
bun run typecheck              # 前端类型检查（必须过，api.ts 的协议类型是手写的）
bun run app:dev                # 开发模式（前端热重载；改 Rust 要重启进程）
cd src-tauri
cargo test --workspace         # 全部测试，无头（当前 355 项，以 AGENTS.md §2 为准）
cargo test -p wwp-core <名称>  # 单个测试
cd ..
pwsh -File scripts\check-layout.ps1   # 前端排版自检：十三条数字判据 + 六页截图（假后端，不起 Rust）
pwsh -File scripts\build-package.ps1  # ★ 交付构建的唯一入口（可加 -CleanData / -SkipBuild）
```

脚本需要 PowerShell 7。CLI 诊断入口（`--diagnose`、`--scan --dir …`、`--probe-fullscreen`、
`--reveal <路径>` 等）全在 `src-tauri/src/cli.rs`，完整表见 AGENTS.md §5。

## 三个"用错就浪费时间"的点

1. **`cargo build --release` 不会嵌入前端资源**，产物窗口是空的。必须
   `pwsh -File scripts\build-package.ps1`。脚本还会校验"前端 invoke 的命令名 vs
   `generate_handler!` 注册名"一一对应。
2. **`wwp-core` 不允许依赖 `tauri`**（有测试守着）：引擎必须能无头测试，
   这是全部 355 项测试能随便跑的前提。
3. **release 构建的 stdout 不可见**：一切排查看 `release\WindowsWallPaper\logs\app.log`。

## 架构（三层，边界明确）

- **`frontend/`** — React 19 + Tailwind 4 界面。`api.ts` 是**手写**协议类型：
  Rust 侧 `#[serde(rename_all = "camelCase")]` 决定字段名，两边不同步编译也照过
  （AGENTS.md §7.4）。`tooltip-texts.ts` 集中全部悬浮提示文案（编译期打进 exe）；
  扫描状态的唯一来源是 `useScanWatcher.ts`。
- **`src-tauri/crates/wwp-core/`** — 引擎。配置、扫描/索引（JSONL）、筛选、选择器（固定序列，
  一轮不重复）、换纸（解码 → 按屏裁切 → 写 BMP → `IDesktopWallpaper`）。纯数据 + 纯函数、
  无头可测；**凡判断逻辑都应抽成这里的纯函数再测**
  （AGENTS.md §6 有两次"藏在壳里测不到"的教训）。
- **`src-tauri/src/`** — 外壳。`main.rs`（分发 + `generate_handler!` 命令白名单）、
  `commands.rs`（前端命令）、`playback_manager.rs`（调度线程：每屏各自到点换纸）、
  `nsfw.rs`、`tray.rs`、`broadcast.rs`、`window_state.rs`、`playback_state.rs`、`cli.rs`。

关键数据与文件：

- `settings.toml`：`libraries[]`（顶层裸键，**必须写在第一个 `[表]` 之前**，§7.16）→
  `[general]` → `[[playlists]]` → `[monitors.'设备路径']`。目录不存在**不拒绝保存**（§10.30）。
- `data/`：`playback-state.json`（退出时记住每屏当前/下一张）、`window-state.json`、
  `nsfw-state.json`、`image-offsets.json`（每屏每图的取景偏移）；图库索引在 `data/index/*.jsonl`。
- `layout-check/`：排版自检入口——假后端 + 真前端在 Chrome 里渲染，判据是**数字**
  不是截图（§9 第 1 条；判据要问"数到的东西有没有被真的用过一次"）。

## 版本号：每次有意义的改动，四个文件必须同时改

`src-tauri/Cargo.toml`（**`[package]` 与 `[workspace.package]` 两处**）、
`src-tauri/crates/wwp-core/Cargo.toml`（界面「关于」显示的是它）、
`src-tauri/tauri.conf.json`、`package.json`。
步长规则见 AGENTS.md §16.1；改完在 `docs/版本说明.md` 加一行、刷新 AGENTS.md §2 的数字。

## 硬约束（用户明确要求，完整版见 AGENTS.md §12）

- **全程中文**：界面、注释、提交信息、文档。
- **不在项目之外下载任何东西**；需要联网的新依赖先问用户。
- **从不动用户的文件**：图库路径只读；**任何情况下都不还原壁纸**（§10.10）。
  （1.17.0 的 Crop 物理裁剪已在 1.18.0 按用户要求彻底删除。）
- **交付时清掉测试内容**（`build-package.ps1 -CleanData`，保留 `config/`）。
- 用户会 C 和 Python、**不熟 Rust**：解释用架构语言，不要堆 Rust 术语。
- 提交信息写清"为什么"；`git commit -m` 带 `<`/`>` 会被 PowerShell 当重定向，
  **用 `-F 临时文件`**。

## 工作完成后必须清理过程产物

每次完成一项工作（尤其跑过测试、构建、`layout-check.ps1` 之后），收尾时必须清掉本次产生的编译废物与临时文件：

- 优先运行项目根目录的清理脚本：`pwsh -File clean-cache.ps1`（只列不删用 `pwsh -File clean-cache.ps1 -WhatIf`）；
- 它清 `src-tauri\target`、`dist`、`layout-check-dist`、`layout-check-shots`、`src-tauri\gen`、临时日志与运行时缓存；**不动**源码、`config\`、`data\index\`、`data\trash\`、`ref\`、`release\rollback\`；
- 自己创建的临时脚本、临时文件也要在收尾前删除；不要把这些过程产物提交进 git，也不要留在工作区。

## 设计铁律（完整理由在 AGENTS.md §7 / §10）

- 同一件事不要有两个开关、两套实现（§7.3 / §10.8）。
- 界面不堆说明文字：一律悬浮提示，且只在 `tooltip-texts.ts`（§10.22）。
- 涉及真实壁纸/托盘/合成的行为测不了（§9）：`cargo test` 只覆盖纯函数；
  真机验收用 `cli.rs` 的探针 + 用户本人确认，不要试图自动化。
- 动性能先量后动，数字写实测值（§13）。

## 文档导航

| 文档 | 读它的时机 |
|---|---|
| AGENTS.md | 接手时先读；改完项目要同步它（§15） |
| TECHNICAL.md | 配置字段表、数据目录、命令行、排查 |
| docs/设计规格.md | 改架构 |
| docs/技术备忘.md | Windows API 怪现象、"程序自己退出"取证 |
| docs/index-jsonl.md | 想直接看索引文件 |
| docs/版本说明.md | 版本史（升版本加一行） |