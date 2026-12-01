# ProjectLauncher · 项目启动器

使用 **Rust + [CPUI](https://github.com/DEEIX-AI/cpui)** 的原生多项目启动器。界面由 CPU 渲染；配置、进程管理、端口查询及日志解析全部由 Rust 实现。当前构建不依赖 Qt、Node.js 或 WebView。

[浅色界面](docs/screenshots/projects.png) · [深色界面](docs/screenshots/projects-dark.png)

## 功能

- 项目新增、编辑、删除；原生目录选择；命令步骤添加、删除和排序。
- 命令项目与多行脚本项目；步骤共享同一个 Shell 环境，失败时中止后续步骤。
- 多项目并行运行、单独启停、一键启停；一键启动前检查指定 TCP 端口，经应用内确认后释放。
- 退出前确认，停止项目时清理所属进程树；脚本每轮执行一次，不自动重启。
- 实时中文 UTF-8 日志、ANSI 标准/高亮/256/RGB 前景与背景色、粗体、斜体、下划线。
- 日志复制、保存、清空、自动跟随；关闭跟随后使用虚拟列表查看历史。每项目最多 10,000 行 / 1 MB 文本。
- TCP LISTEN 端口查询（IPv4 / IPv6）、进程名称与 PID、结束前重新核对占用信息；无需 `lsof` / `ss`。
- 兼容 Qt / Tauri JSON 配置；导入、导出、编辑 JSON、刷新、自动备份、原子保存和实例锁。
- 项目搜索、运行状态筛选、明暗主题；快捷键 `Ctrl+N` 新建、`Ctrl+F` 搜索、`F5` 刷新（macOS 使用 Command）。

## 构建与启动

使用 Rust 1.94.0，版本由 `rust-toolchain.toml` 固定。CPUI 固定为 `0.1.2`；提交的 `Cargo.lock` 锁定完整依赖。

### Linux

以 Ubuntu 24.04 为例：

```bash
sudo apt-get install build-essential pkg-config libfontconfig1-dev libxkbcommon-dev \
  libwayland-dev libx11-dev libxcursor-dev libxi-dev libxrandr-dev libclang-dev \
  fonts-noto-cjk zenity
cargo build --release --locked
./target/release/project-launcher
```

CPUI 的 Linux 文件对话框调用 `zenity` 或 `kdialog`，请至少安装一个。目录也可以直接输入；JSON 配置可在应用中编辑。Linux 运行时仍使用系统的字体、Fontconfig、X11/Wayland 和 xkbcommon 库；发布包不是静态链接的独立 AppImage。

### Windows

安装 Rust MSVC 工具链及 Visual Studio 2022 的 C++ 构建工具，然后执行：

```powershell
cargo build --release --locked
.\target\release\project-launcher.exe
```

无需 Qt SDK、`windeployqt` 或 WebView2。Windows 命令使用系统 Windows PowerShell；Unix 使用 `/bin/sh`。命令是非交互执行，不提供 stdin 或 PTY。持续运行的服务不会自动进入下一步骤，需要并行的服务应配置为不同项目。

### macOS

安装 Xcode Command Line Tools 和 Rust 后运行相同 Cargo 命令；最低系统版本按 CPUI 的要求为 macOS 13。macOS 构建已加入 CI，但本次本地环境尚未进行 macOS 桌面实机验收。

## 配置迁移

默认使用统一的 `ProjectLauncher` 配置目录：

| 平台 | 配置路径 |
| --- | --- |
| Windows | `%APPDATA%/ProjectLauncher/config.json` |
| Linux | `${XDG_CONFIG_HOME:-~/.config}/ProjectLauncher/config.json` |
| macOS | `~/Library/Application Support/ProjectLauncher/config.json` |

也可指定隔离配置：

```bash
./target/release/project-launcher --config /path/to/config.json
```

首次启动时，若新目录还没有配置，会在锁定旧配置后复制到新目录，保留旧文件原样；新配置存在时优先使用新配置。通过 `--config` 指定路径时不会自动迁移。损坏的旧 JSON 也会原样迁移，供编辑器修复。旧版主题偏好需要重新选择。

首次写入前，将原文件备份为 `config.json.pre-cpui.bak`；已有 `.pre-qt.bak` 保留。旧的单个 `command` 自动迁移为 `commands` 数组，项目和顶层扩展字段保留。配置解析失败时进入配置管理页，可修复原始 JSON 或导入备份；不会自动写入空配置。

主题和日志跟随设置存入 `.ui.json`。Qt 的 `.ui.ini` 不迁移。CPUI 实例使用 `.cpui.lock` 的操作系统文件锁；文件保留在磁盘是正常现象，进程退出后锁自动释放。升级前关闭旧版本；发现 Qt 的 `.lock` 文件时拒绝打开，确认旧版已退出后再清理其失效锁。旧 Qt / Tauri 不参与新的实例锁，请勿同时修改同一配置。

示例配置见 [examples/config.json](examples/config.json)。

## 测试与打包

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
python3 scripts/package.py
```

打包脚本需要 Python 3.11+（Windows 可使用 `python` 代替 `python3`）。`--installer` 在 Linux 额外生成 DEB（需要 `dpkg-dev`），在 Windows 额外生成 NSIS 安装包（需要 NSIS）。产物默认位于 `packages/`：Linux tar.gz / DEB、Windows ZIP / NSIS、macOS 包含 `.app` 的 tar.gz。安装包不包含用户配置，卸载保留用户数据。macOS 包尚未签名或公证。

CI 在 Linux、Windows 和 macOS 上执行格式检查、Clippy、测试、构建及打包。标签 `v*` 必须与 `Cargo.toml` 版本一致；发布流程生成构建证明和 SHA-256 清单，先上传并核对 draft 的全部附件，再发布。手动从分支运行 Release 不会发布。已有 draft 需要人工检查后恢复，流程不会覆盖已存在的 Release。正式版本由版本标签触发发布，构建结果与附件以 GitHub Actions 和 Release 页面为准。

可导出离屏界面截图：

```bash
PROJECT_LAUNCHER_SCREENSHOT_DIR=/tmp/project-launcher-ui cargo test --locked --bin project-launcher
```

## 目录与架构

- `src/app.rs`：CPUI 界面、应用状态和交互确认。
- `src/config.rs`：配置兼容、校验、备份、原子持久化和实例锁。
- `src/runner.rs`：Shell、后台输出、退出码和跨平台进程树生命周期。
- `src/ports.rs` / `src/batch.rs`：系统 TCP 表、占用核验、可取消的一键启动状态机。
- `src/logs.rs`：分块 UTF-8 / ANSI 解码、样式和日志容量限制。
- `tests/core.rs`：实际进程、端口、配置和日志回归测试；界面测试位于 `src/app.rs`。
- `scripts/` / `packaging/`：Rust 应用打包脚本与桌面入口。
- `legacy/qt/`、`legacy/tauri/`：历史实现，均不参与当前 Cargo 构建。
- [docs/migration.md](docs/migration.md)：迁移设计、行为边界与验证情况。
