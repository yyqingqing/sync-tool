# sync-tool

轻量级 Windows 原生系统托盘 **Git 多仓库自动同步工具**（纯 Rust 编写，零 WebView / 零脚本运行时依赖）。

完全脱离特定编辑器限制（支持 Typora、VS Code、Obsidian 及任意工作流），专注**低频整洁提交、笔直线性历史（永不打叉）、多仓库隔离、冲突安全兜底**与极低常驻资源占用。

## 核心特性

- **极致轻量**：纯 Rust + 原生 Win32 系统托盘（`tray-icon` + `windows-sys`），常驻内存预计 **3 ~ 8 MB**，空闲 CPU 接近 0%，无黑窗闪烁。
- **编辑器无关**：通过原生文件系统监控（`notify`）与 Windows 生命周期事件（锁屏/解锁、休眠/唤醒、关机/注销）自动驱动，无需任何编辑器插件。
- **三种无打叉低频提交策略**（按仓库独立配置）：
  - `session`（停笔打包，默认）：停笔静默 20~30 分钟 / 连续写满 2 小时 / 锁屏或关机时汇总为 1 条提交推送（日均 2~4 条）。
  - `scheduled`（定点打卡）：仅在设定时刻（如 `12:00 / 18:00 / 23:00`）+ 关机前汇总提交 1 次。
  - `assist`（只帮拉推不代提交）：绝不自动 `commit`，仅自动拉取远端、自动推送手写提交，长期未提交时提醒。
- **本机 `git.exe` 兼容**：直接调用系统 `git.exe`（附带 `CREATE_NO_WINDOW` 与超时控制），100% 复用本机代理、Git Credential Manager、SSH 凭据与中文路径。
- **数据安全兜底**：Commit-First、大文件与批量误删熔断、冲突立刻 `rebase --abort` 还原干净现场并支持推送 `conflict/<host>-<ts>` 备份分支。

## 环境准备与构建

> 本项目依赖 Rust 工具链（MSVC 目标需要 Visual Studio C++ Build Tools）。

1. 安装 Rust 工具链（含 `rustc` 与 `cargo`）：
   ```powershell
   winget install Rustlang.Rustup
   ```
2. 执行提交前规范与质量门禁（格式 / Clippy / 分层检查 / 全部测试）：
   ```powershell
   .\scripts\check-gate.ps1
   ```
3. 编译 Release 单文件可执行程序：
   ```powershell
   cargo build --release
   ```
4. 复制 [config.example.toml](config.example.toml) 到 `%APPDATA%\sync-tool\config.toml` 并修改仓库路径，随后运行：
   ```powershell
   .\target\release\sync-tool.exe --check-config
   .\target\release\sync-tool.exe
   ```

## 四层工程结构

```text
sync-tool/
├── Cargo.toml
├── rustfmt.toml / clippy.toml
├── config.example.toml
├── scripts/check-gate.ps1   # 强制提交门禁脚本
├── src/
│   ├── main.rs              # 启动装配根（极薄入口）
│   ├── lib.rs               # 库门面导出
│   ├── domain/              # 第 1 层：纯领域模型、策略状态机、安全规则、端口 Trait（零 I/O）
│   ├── app/                 # 第 2 层：配置校验、Commit-First 线性同步编排、多仓调度器
│   ├── infra/               # 第 3 层：系统 git.exe 适配器、notify 文件监听、外部滚动日志
│   └── platform/            # 第 4 层：CLI、Win32 单实例锁、系统生命周期事件窗口、原生托盘
└── tests/
    └── sync_flow.rs         # 黑盒集成测试（MockGitPort）
```
