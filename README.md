# sync-tool

轻量级 Windows **Tauri v2 多仓库 Git 自动同步桌面工具**（Rust 四层核心 + React 19 / TypeScript / Tailwind CSS v4 管理面板 + 系统 WebView2 + 原生 Win32 生命周期钩子）。

完全脱离特定编辑器限制（支持 Typora、VS Code、Obsidian 及任意工作流），专注**低频整洁提交、笔直线性历史（永不打叉）、多仓库隔离、可视化零手改配置、冲突安全兜底**与极低后台常驻资源占用。

## 核心特性

- **关窗销毁 WebView + 轻量托盘常驻**：关闭主管理窗口时真正销毁 `WebviewWindow`（释放全部 WebView2 渲染子进程内存），仅留系统托盘与 Rust 同步核心常驻（目标后台常驻内存 **15 ~ 25 MB**，空闲 CPU < 0.1%）；左键点托盘或再次双击程序可秒速按需重建窗口。
- **可视化零手改配置**：提供仓库总览卡片、添加/编辑仓库弹窗（Windows 原生文件夹选择 + 自动探测 Git 分支/远端/提交身份）、全局与安全设置页（含 Commit 模板实时预览）与实时日志页，保存即原子写入 `config.toml` 并全链路热重载。
- **编辑器无关 + Windows 生命周期与系统集成**：通过原生文件系统监控（`notify`）与独立线程上的 Win32 隐藏消息窗口监听锁屏/解锁、休眠/唤醒与关机/注销广播；关机（≤ 4 秒，附原生 `ShutdownBlockReason` 提示）与休眠（≤ 1.8 秒）提供限时收尾保护；支持用户级免管理员开机自启（自动附带 `--minimized`）与去重防刷屏的 Windows 原生系统通知。
- **三种无打叉低频提交策略**（按仓库独立配置）：
  - `session`（停笔打包，默认）：停笔静默 20~30 分钟 / 连续写满 2 小时 / 锁屏或关机时汇总为 1 条提交推送（日均 2~4 条）。
  - `scheduled`（定点打卡）：仅在设定时刻（如 `12:00 / 18:00 / 23:00`）+ 关机前汇总提交 1 次，并支持跨重启补打错过定点。
  - `assist`（只帮拉推不代提交）：绝不自动 `commit`，仅自动拉取远端、自动推送手写提交，长期未提交时提醒。
- **本机 `git.exe` 兼容 + 数据安全兜底**：复用本机代理、Git Credential Manager、SSH 凭据与中文路径；支持 `gitReady` 前置健康检查、大文件与批量误删熔断、冲突立刻 `rebase --abort` 还原现场并备份至 `conflict/<host>-<ts>` 分支。

## 环境准备与构建

> 本项目依赖 **Git for Windows（`git.exe`，需在 `PATH` 或通过 `general.git_path` 指定）**、Rust MSVC 工具链（含 `rustc`、`cargo`）、Node.js 与 `pnpm`，以及 Windows 10/11 系统自带 Edge WebView2。

1. 安装前端依赖：
   ```powershell
   pnpm install
   ```
2. 运行全量双栈质量门禁（静态红线 + Biome + TypeScript + Vite 构建 + `cargo fmt/clippy/test`）：
   ```powershell
   .\scripts\check-gate.ps1
   ```
3. 开发模式联调（启动 Vite + Tauri 桌面应用）：
   ```powershell
   pnpm tauri dev
   ```
4. 一键构建发布产物（自动过门禁，产出中文免 UAC NSIS 安装包 + 绿色单文件 `sync-tool.exe` 与 SHA-256）：
   ```powershell
   .\scripts\build-release.ps1
   # 仅构建绿色单文件版：
   .\scripts\build-release.ps1 -PortableOnly
   ```
   > 提示：Windows 10/11 原生系统通知依赖开始菜单快捷方式注册的应用标识（AUMID），建议优先使用 NSIS 安装版获得完整通知支持；绿色单文件版在未安装环境下可能被系统抑制弹窗通知。
   >
   > **GitHub Actions 自动发版**：同步更新 `tauri.conf.json`、`src-tauri/Cargo.toml`、`package.json` 三端版本号后，推送匹配标签（如 `git tag -a v0.1.0 -m "Release v0.1.0" && git push origin v0.1.0`），`.github/workflows/release.yml` 将自动过门禁并生成包含 NSIS 安装包、绿色版与 `SHA256SUMS.txt` 的 Release 草稿。
5. 常用启动参数：
   ```powershell
   .\src-tauri\target\release\sync-tool.exe --check-config
   .\src-tauri\target\release\sync-tool.exe --minimized
   .\src-tauri\target\release\sync-tool.exe --config D:\path\to\config.toml
   ```

## 双栈四层工程结构

```text
sync-tool/
├── .github/
│   ├── release.yml               # GitHub Release Notes 自动分类模板
│   └── workflows/
│       ├── ci.yml                # Push / PR 自动双栈门禁 CI
│       └── release.yml           # v*.*.* Tag 自动门禁 + Release 打包发布
├── package.json / pnpm-lock.yaml / biome.json / tsconfig.json / vite.config.ts
├── config.example.toml
├── scripts/
│   ├── check-gate.ps1            # 双栈强制提交门禁脚本
│   └── build-release.ps1         # Release 打包、版本三致校验与 SHA256SUMS 生成
├── src/                          # React + TypeScript + Tailwind CSS v4 管理界面
│   ├── api/                      #   第 1 层：唯一允许导入 @tauri-apps/* 的 IPC 边界
│   ├── hooks/                    #   第 2 层：状态管理与事件订阅生命周期
│   ├── pages/                    #   第 3 层：仓库总览 / 全局设置 / 实时日志
│   └── components/               #   第 4 层：纯展示与表单组件（ui / repos / settings）
└── src-tauri/                    # Rust 四层后端（仅 platform/ 与装配根触碰 tauri）
    ├── Cargo.toml / tauri.conf.json / capabilities/default.json
    ├── src/
    │   ├── main.rs               #   极薄入口（<= 30 行）
    │   ├── lib.rs                #   装配根与库门面（<= 180 行）
    │   ├── domain/               #   第 1 层：纯领域模型、策略状态机、安全熔断、端口 Trait
    │   ├── app/                  #   第 2 层：配置校验/热重载、Commit-First 同步服务、多仓调度
    │   ├── infra/                #   第 3 层：git.exe 适配、notify 监听、state.toml 账本、日志
    │   └── platform/             #   第 4 层：CLI、单实例、Win32 生命周期、启动装配、通知、托盘与 Commands
    └── tests/
        ├── sync_flow.rs          #   Mock 黑盒集成测试、M3 IPC 契约、M4 通知/电源收尾与安全回归测试
        └── real_git_flow.rs      #   真实本地 git.exe 双设备线性同步、冲突兜底与熔断端到端测试
```
