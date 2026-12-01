# Qt → Rust / CPUI 迁移方案

## 实现选择

当前入口为根目录 Cargo 工程，版本 3.0.0。CPUI 0.1.2 负责窗口、布局、输入、系统文件对话框和 CPU 渲染。应用完全使用 Rust，不保留 Qt FFI、C++ 业务模块或 Web 前端。历史 Qt 工程迁入 `legacy/qt/`，旧 Tauri 工程保留；它们不参与当前构建。

核心库 `src/lib.rs` 不使用 CPUI 类型，界面通过核心结构体、事件和唤醒回调交互。无需为核心功能启动窗口。采用标准线程和有界通道实现进程输出，不为应用业务层引入异步运行时。CPUI 的传递依赖仍由框架自行决定，不能据此声称整个依赖树没有异步库。

| 原 Qt 模块 | Rust 实现 | 主要行为 |
| --- | --- | --- |
| Window / ProjectEditor / Theme | `app.rs`、CPUI | 侧栏、项目与脚本编辑、命令排序、配置与端口页面、主题、确认弹窗 |
| Config / QSaveFile / QLockFile | `config.rs`、serde_json、tempfile、fs2 | 兼容旧 JSON、扩展字段、首次备份、原子替换、实例锁 |
| Runner / QProcess | `runner.rs`、std::process | 共享 Shell、实时 stdout/stderr、退出码、并行运行和进程树回收 |
| Ports / 系统命令 | `ports.rs`、netstat2、sysinfo | 系统 TCP LISTEN 表、进程名称/PID/启动时间、结束前重查 |
| BatchLauncher / QtConcurrent | `batch.rs`、工作线程与取消标志 | 全部目录预检查 → 端口查询 → 用户确认 → 释放并复查 → 启动 |
| AnsiRenderer / QTextDocument | `logs.rs`、CPUI Canvas/虚拟列表 | 分块 UTF-8/ANSI、样式、回车进度覆盖、容量限制 |
| CMake / CPack | Cargo、`scripts/package.py` | 单原生二进制、便携包、DEB、NSIS、macOS app bundle |

## 线程与生命周期

UI 线程只处理状态和 CPUI 声明。每个项目由一个监控线程管理 Shell，stdout 与 stderr 各由读取线程增量读取；有界输出队列施加背压，防止高频日志无限积压。后台输出、进程退出和端口任务结束时调用 CPUI Waker，空闲时不需要固定频率刷新。

Unix 进程通过 `setsid` 建立独立进程组。停止和正常 Shell 退出均对所属组清理。Windows 创建带 `KILL_ON_JOB_CLOSE` 的 Job Object；PowerShell 先等待启动门，分配到 Job 成功后才执行用户代码，避免子进程在纳管前启动。退出码在日志中保留。停止请求由监控线程执行，不在 UI 中等待长命令。

关闭窗口时，如果仍有运行项目或一键启动操作，先询问；确认后取消待启动操作、结束全部项目并等待完成事件，再退出。Runner 析构也会停止并回收任务，先断开输出接收端，避免满队列导致关闭死锁。仅改变主题不会重启进程。

显式脱离 Unix 进程组的 daemon 不在管理范围内；强制关闭启动器或系统崩溃时，Unix 不提供 Windows Job 的自动回收保证。命令保持 POSIX `set -e` / Windows PowerShell 的失败语义；条件表达式及同一步中被后续成功掩盖的退出码，遵循 Shell 自身规则。

## 一键启动与端口行为

一键启动忽略项目搜索和状态筛选，对全部配置项目每轮各执行一次。存在运行任务时按钮变为一键关闭。端口检查或释放期间可以取消；取消后不会继续启动项目。单独启动项目不触发全局端口释放。

所有工作目录在释放端口前校验。无法读取系统 TCP 表、无法识别占用者、进程身份变化、权限不足或端口无法释放，都视为失败；不会将查询失败展示为空闲。结束前重新查询端口并比较 PID、名称和启动时间，保护 PID 0/1 以及启动器自身。共享多个端口的同一占用进程不会重复结束，最终统一复查所有端口。端口查询与进程身份核验之间仍存在操作系统层面的竞争窗口，不提供跨进程事务保证。

Linux 和 Windows 使用 `netstat2` 的操作系统接口，不再依赖外部 `lsof` / `ss` / `taskkill`。Linux 文件选择仍沿用 CPUI 的 `zenity` / `kdialog` 实现。

## 配置持久化

默认配置目录改为 `ProjectLauncher`。首次启动且新配置不存在时，锁定旧目录的配置并原样复制，旧文件不修改；已有新配置不会覆盖，通过 `--config` 指定文件时不迁移。保留顶层和项目扩展字段；额外保留命令步骤扩展字段。兼容单 `command`、`commands`、`type: script`、UTF-8 BOM、空工作目录和缺省类型。`startupPorts` 校验为 1–65535 的整数并去重。

首次保存备份原始字节到 `.pre-cpui.bak`，不会覆盖已有备份。保存前先完整校验，在同目录临时文件中写入和同步，再原子替换；保存失败不更新界面中的正式配置。Unix 额外同步父目录。解析失败保留原始编辑内容，禁止通过新建项目意外覆盖损坏配置，修复通过 JSON 保存或明确导入完成。

实例锁使用 `.cpui.lock` 上的内核文件锁，不删除锁文件，避免出现两个不同 inode 的锁。配置路径解析到规范路径，符号链接别名共用锁。硬链接和旧 Qt/Tauri 版本不具备跨实现的锁协议，升级时需要先关闭旧版。检测到 Qt `.lock` 时拒绝打开。

导入/JSON 保存/刷新需要确认；运行任务停止后才应用新配置。刷新不写磁盘；保存或导入才创建备份。导出另存文件，不通过导出来覆盖当前配置。

## 日志与界面

stdout/stderr 各自持有增量 UTF-8 解码和 ANSI 样式，随后合并为同一个项目日志。二者的跨流时序由读取线程到达顺序决定。支持标准/高亮/256/RGB 前景背景色及粗体、斜体、下划线，丢弃 OSC 等终端控制内容。跨分块中文、ANSI 和 CRLF 正确拼接；每项目限制 10,000 行和 1 MB 文本，包括超长单行。

自动跟随显示当前视口能容纳的最新行；关闭跟随后使用虚拟列表滚动查看历史。长行在视口边缘裁切，复制/保存获取完整文本。日志不是完整终端模拟器，不支持 stdin、PTY 或任意光标定位。保留全部日志的内存大小还包括样式和数据结构开销，1 MB 是文本容量限制。

项目编辑使用右侧面板；明暗主题和最小窗口尺寸有离屏渲染检查。主题和跟随偏好写入 `.ui.json`，不迁移 Qt 专用 `.ui.ini`。

## 验证与发布

本地回归覆盖配置兼容、损坏配置修复入口、备份与实例锁；共享 Shell/失败中止、并行执行、脚本单次运行、停止与正常退出时清理后代；实际 IPv4/IPv6 监听查询、自身保护、过期占用拒绝、子进程端口释放、一键启动确认/取消；分块中文与 ANSI、超长日志和队列背压。离屏 UI 检查主页面、端口、配置、项目编辑、关闭确认、深色和紧凑窗口，并通过快捷键模拟搜索、新建与取消。

CI 已改为 Rust，在 Linux / Windows / macOS 原生 runner 上验证并打包。发布时对最终归档生成构建证明，检查全部平台产物和摘要，创建 draft 上传全部附件并校验，再发布。正式发布由匹配 Cargo 版本的标签触发，构建结果以 GitHub Actions 记录为准。Windows 和 macOS 的实际桌面运行、文件对话框与安装行为仍需要对应平台验收；本地交叉检查不能替代这些验证。

上游参考：[CPUI 源码与平台说明](https://github.com/DEEIX-AI/cpui)、[CPUI 文档](https://cpui.io)。CPU 渲染能移除 Qt/WebView 运行库需求，但应用整体内存与启动速度需要以最终二进制实测，不引用上游 hello 示例作为本项目性能数据。

### 本次本地构建记录

Linux release 已在 Xvfb 下实际启动，通过原生点击运行示例项目并正常接收 WM 关闭事件。1240×820 窗口、两个示例项目、未运行任务时观察到 RSS 约 26 MB；此为单次本机测量，不是跨平台性能承诺。Linux 可执行文件约 8.7 MiB，`ldd` 未发现 Qt 依赖。Linux tar.gz / DEB 和 Windows GNU x64 release / ZIP / NSIS 已在本机生成并检查；Windows 仅验证交叉编译及包结构，未进行安装和桌面实机运行。

## 项目命名

英文显示名统一为 `ProjectLauncher`，中文名为“项目启动器”；包名、命令和发布产物前缀使用 `project-launcher`，Rust 库名使用 `project_launcher`。桌面应用标识统一为 `com.projectlauncher.app`，配置放在平台配置根目录的 `ProjectLauncher/config.json`。Windows 安装目录、开始菜单、注册表卸载项和 macOS app bundle 均使用 `ProjectLauncher`。源码中旧应用标识仅保留在默认配置迁移入口，用于识别升级前的数据。
