# 历史 Qt 实现

该目录保存迁移前的 Qt 2.0.1 源码、测试、CMake 配置及文档，仅供回溯。当前应用使用仓库根目录的 Rust / CPUI 工程。

历史 Qt 构建入口为 `cmake -S legacy/qt -B build-qt`，需要旧版文档所述的 Qt 6 SDK。该目录和 `workflows/*.reference` 不参与当前构建或 CI。
