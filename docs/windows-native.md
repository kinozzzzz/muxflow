# Windows 原生 EXE 开发流程

状态：**Windows 原生 Release EXE 已构建成功，并通过原生字体及真实窗口启动回归；Windows 11 GUI 实机验收及分发包待完成**。
Windows 使用独立 OpenSSH 进程、Job Object 和有界管道；桌面直接调用共享的
`remote-helper` 安装事务，不再执行本机 Unix helper。
现有 [WSL2/WSLg 版本](windows.md) 是独立的实验入口。

## 首版边界

默认以 Windows x86-64 原生 GPUI 窗口连接 Linux/macOS SSH 主机为首版。
窗口、字体、输入法、文件选择器、剪贴板和配置目录都应由 Windows 提供。
远端继续运行同一版本的 `muxflow-host` 和 tmux，保留现有协议及终端引擎。

```text
Windows: muxflow-gpui.exe / GPUI / desktop-core
                         │
                 Windows OpenSSH
                         │
Linux/macOS: muxflow-host → tmux → shell / agent
```

Windows 本机 PowerShell 会话需要另一种 ConPTY 后端，不属于这条 tmux 移植路线。
如果需要本地 Linux 会话，应增加显式 WSL connection 类型：Windows 负责窗口，
`wsl.exe --distribution ... --exec ...` 只负责宿主桥接。不要再次把整个 GUI 放进 WSL。
首版没有本地后端时，应显示添加 SSH 主机的引导，不自动建立一个必然失败的 Local profile。

## 开发机准备

使用原生 Windows x86-64 开发机，仓库放在 Windows 文件系统，例如
`C:\src\muxflow`。需要：

1. PowerShell 7.2+、Git 和 rustup。
2. Visual Studio 的 C++ 桌面开发工具、x64 MSVC 编译器及 Windows SDK。
   官方要求见 [Rust Windows 开发环境](https://learn.microsoft.com/en-us/windows/dev-environment/rust/setup)
   和 [MSVC prerequisites](https://rust-lang.github.io/rustup/installation/windows-msvc.html)。
3. `rust-toolchain.toml` 固定的 Rust 版本，使用 MSVC 工具链，不自行修改版本绕过编译错误。
4. Windows OpenSSH Client。开发者先在同一 Windows 用户下配置密钥、验证主机指纹，
   并确认批处理认证成功。Windows 用户配置位于 `%USERPROFILE%\.ssh\config`，
   见 [Microsoft OpenSSH 配置说明](https://learn.microsoft.com/en-us/windows-server/administration/OpenSSH/openssh-server-configuration)。

在 x64 Developer PowerShell 中切换到仓库目录，再进入 `pwsh`：

```powershell
# 当前仓库固定 1.97.1；以后以 rust-toolchain.toml 为准。
rustup toolchain install 1.97.1-x86_64-pc-windows-msvc --profile minimal --component rustfmt --component clippy
pwsh
./release/windows/native/dev.ps1 -Action Doctor
./release/windows/native/dev.ps1 -Action Doctor -Configuration Release
```

Release 还需要 SDK 的 `fxc.exe`：GPUI 0.3.12 的 Windows build.rs 用它编译
HLSL shader。可以把 SDK 的 x64 bin 目录放进当前 shell 的 PATH，或设置
`$env:GPUI_FXC_PATH` 为 fxc.exe 的完整路径。不要用 Linux 交叉检查替代这一步。

脚本只检查现有环境，不安装软件、不修改系统 PATH 或执行策略。

## 日常命令

```powershell
# 已可编译的平台无关协议、布局、重放测试；不运行本机 tmux 测试。
./release/windows/native/dev.ps1 -Action TestPortable

# 执行 Windows 管道、进程退出、文件覆盖恢复及共享 helper 测试。
./release/windows/native/dev.ps1 -Action TestBackend

# 检查完整原生桌面。
./release/windows/native/dev.ps1 -Action Check

# 通过检查后链接真实 PE EXE；Run 会先重新构建。
./release/windows/native/dev.ps1 -Action Build
./release/windows/native/dev.ps1 -Action Run
./release/windows/native/dev.ps1 -Action Build -Configuration Release

# 对已构建的 EXE 检查原生字体，并实际打开、关闭窗口。
./tests/release/test-windows-startup.ps1 -Executable tmp/windows-native/target/x86_64-pc-windows-msvc/release/muxflow-gpui.exe
```

不使用 `cargo build --workspace`：`muxflow-host` 是远端 Unix 程序，不能作为 Windows
本机 sidecar 一起编译。每次只构建正在改动的 crate，同时只运行一个 Cargo build。

构建缓存位于 `tmp/windows-native/target`；每次调用的日志位于独立的
`tmp/windows-native/runs/<id>/build.log`。只有本次 Cargo 成功且产物通过 x64 PE
标头检查后才写入 `BUILD.json`，记录 Git revision、dirty 标志、目标、Rust 版本和
EXE SHA256。`guiAcceptance` 仍是 `not_run`，`distributionReady` 仍是 false。
已有缓存 EXE 或成功的 Doctor 不能生成一次新的成功构建记录。

## 实现与验收范围

| 阶段 | 涉及代码 | 必须满足的完成条件 |
| --- | --- | --- |
| 0. 可移植模型（已实现） | `crates/tmux-control/src/{lib,discovery}.rs` | Windows 能编译协议、布局、快照及其测试；Unix 的 executable/discovery 和真实 tmux 测试继续工作。 |
| 1. SSH 进程与管道（已实现） | `desktop-core/src/connection/{transport,writer}.rs`、`transport/control_master.rs`、`files/{bulk_protocol,bulk_pool}.rs`、`files/scheduler/lifecycle.rs`、`ports.rs` | 原生 Windows OpenSSH 建连；有界读写、取消、超时、重连；退出或崩溃不遗留 bridge/forward 进程；不再依赖 `/bin/sh`、`poll/fcntl`、Unix control socket 或 `libc::kill`。 |
| 2. 远端 helper 部署（已实现） | `apps/host/src/remote_helper.rs`、`desktop-core/src/connection/{helper,helper_release}.rs` | 提取可复用的远端 probe/install 逻辑，桌面直接调用 SSH；Windows 不执行 ELF/Mach-O；保留平台/架构、摘要校验、升级确认、重启和回滚。 |
| 3. 状态与本地文件（已实现） | `app_state.rs`、`connection/profiles.rs`、`perf_log/sink.rs`、`connection/files/{local_destination,destination_lease,local_staging,clipboard_staging,download_naming,upload_manager,download_manager}.rs` | Windows 路径和访问控制、文件身份、并发预留、安全发布及恢复；保留已有传输安全和结果语义。 |
| 4. 原生桌面行为（已接入，实机待验） | `desktop-gpui/src/connection_ui/resume_recovery.rs`、`paths.rs`、`desktop-core/src/{power_events,external_links,notifications}`、`files/{download_opener,native_clipboard}.rs` | 窗口、中文 IME、DPI、恢复、剪贴板、文件对话框、浏览器/Explorer、通知通过实机测试；首次启动能添加 SSH profile。 |
| 5. 分发与更新 | `release/windows/native`、`release/about.toml`、`third-party-licenses.mjs`、`update_check.rs`、release workflow | 带资源和 license notices 的包、同版本远端 helpers、安装/卸载和更新回滚、签名策略、干净机器验收；然后才启用正式发布。 |

阶段 1 的 Windows 连接不要伪造 ControlMaster 成功。交互连接和 bulk pool 可以分别
持有独立 SSH 进程，复用现有协议。Windows 子进程应明确管理生命周期，例如使用
Job Object；必须测试应用异常退出和取消正在阻塞的管道写入。SSH 参数逐项传给进程，
不能拼接为 `cmd /c` 或 PowerShell 命令。主机指纹检查和 BatchMode 行为不能降级。

阶段 2 优先提取现有安装实现，避免在桌面和 host 复制两套安装脚本。
开发版 helper 必须来自本次源码构建，通过现有
`ADE_HOST_HELPER_LINUX_X86_64_PATH`、`ADE_HOST_HELPER_LINUX_AARCH64_PATH`、
`ADE_HOST_HELPER_MACOS_AARCH64_PATH` 指定目标文件。发布版仍使用同一 release tag 的
`helpers.json`。Windows 开发版要求显式指定这些同源码 helper 文件，不尝试本机编译或运行 Unix host。

阶段 3 使用当前用户和 SYSTEM 的受保护 DACL，固定父目录句柄并拒绝 reparse point。
Windows 实现覆盖父目录替换、大小写别名、保留设备名、ADS、UNC/长路径及中文文件名；文件身份应来自
打开的句柄。确认覆盖采用“原文件移入备份 → 发布完整临时文件 → 清理备份”的句柄操作，
事务日志记录文件身份，失败回滚；崩溃后恢复拒绝删除同名外来文件。该流程存在短暂的目标
路径空缺，不声称具备 Unix rename exchange 的原子交换语义。结果仍区分成功、清理失败与
不确定；不确定时保留恢复材料。远端 POSIX mode 不映射为 Windows ACL。

阶段 5 在当前代码上仍未实现。不要直接发布 `target` 目录中的 EXE：还要枚举运行时
DLL、资源和字体，扩展 Windows 依赖的许可证扫描（当前 `release/about.toml` 只列了
Linux/macOS），并附带 notices。首个候选包可以使用 ZIP；安装器再建立每用户目录、
开始菜单入口和卸载项。Windows 不能执行目前 updater 的 `curl | bash` 路径，也不能
原地覆盖运行中的 EXE；更新需要退出后的替换与恢复流程。

## CI 与实机验收

`.github/workflows/windows-native.yml` 提供三个不同的结果：

- `portable`：在 Windows runner 执行脚本契约测试和 `tmux-control` 测试。相关 PR
  自动运行。这一项成功只证明基础库和开发脚本。
- `backend`：相关 PR 自动在 Windows 执行 `desktop-core` 和 `remote-helper` 单元测试，
  包括阻塞管道超时、应用异常退出的 Job 清理、下载覆盖与中断恢复。
- `desktop`：相关 PR 自动使用 MSVC/SDK 检查完整桌面；手动选择 `desktop=true`
  或推送到 `build/windows-native-*` 构建分支则链接 Release EXE。失败保留诊断并保持
  job 失败；不使用 `continue-on-error`。成功链接后，通过原生 DirectWrite 检查全部
  10 个内嵌字体变体，再实际打开窗口、确认进程保持运行并正常关闭；只有启动检查通过
  才上传开发用 EXE、SHA256SUMS、BUILD.json、STARTUP_CHECK.json 和使用说明，
  artifact 保留 14 天。上传前验证 PE 格式、源码 revision 和摘要。
  该产物没有安装器或签名，`guiAcceptance` 仍为 `not_run`，不是正式分发包。

新 workflow 提交到 GitHub 后才能由 Actions 执行。手动触发入口通常要求 workflow
先存在于默认分支，再选择要检查的分支。当前工作区修改不会自动出现在远端 runner。

原生候选包至少在一个未安装 WSL 的 Windows 用户环境中完成下列测试，并把记录
绑定到 EXE SHA256、helper SHA256 和构建 revision。每项记录 `pass/fail/not_run`，
缺失项不能用 CI 编译成功替代：

- 打开和关闭真实窗口；100%/150%/200% 缩放、多显示器切换、中文输入组合与候选框。
- 标题栏空白区拖动、双击最大化/还原；右侧最小化、最大化/还原和关闭按钮；主菜单 View → Toggle Full Screen 进入及退出全屏。分别检查标签位于标题栏内/外的布局，并确认点击标签和按钮不会拖动窗口。
- 添加 SSH 主机；未知指纹、认证失败、ProxyJump、自定义 config 路径的提示。
- 缺失/过期 helper 的检查、安装、明确允许升级、失败回滚和再次连接。
- tmux 会话创建、切换、关闭窗口后恢复；输入、复制、粘贴、滚动和终端尺寸变化。
- Windows 中文/空格路径的上传下载；重复文件名、取消、覆盖确认、磁盘满、断线恢复。
- 剪贴板文本和图片、打开链接、Explorer 定位文件、通知点击行为。
- 睡眠恢复、断网重连、强制结束 EXE 后不存在遗留 SSH 转发和锁。
- 候选包安装、升级、失败恢复、卸载后保留用户配置，远端 tmux 会话仍可继续使用。

### 最大化后无法还原的修复

GPUI 0.3.12 的 Windows 后端把 `zoom_window()` 实现成了单向最大化：即使窗口
已经最大化，也再次发送 `SW_MAXIMIZE`。本仓库通过 `vendor/gpui-pre-windows`
补丁，让已最大化的窗口执行 `SW_RESTORE`，同时修复标题栏还原按钮和 Window → Zoom。
标题栏中的侧栏上方空白、标签条空白和保留拖动区交给 Windows 原生 caption 命中测试，
用于拖动、从最大化拖回普通窗口，以及双击最大化/还原。

`test-windows-startup.ps1` 现在通过 UI Automation 调用实际的 Maximize/Restore
按钮，连续检查两轮窗口状态；通过后记录 `titleBarMaximizeAndRestore=passed`。
这项检查需要 Windows 原生运行，不能用 Linux 交叉编译代替。鼠标拖动、双击、
Snap 和多屏 DPI 交互仍需按照上面的实机清单验收。

## 当前验证记录

2026-12-10，在 Linux 容器中使用仓库固定 Rust 1.97.1：

- `desktop-core` 与 `remote-helper` 的 Windows MSVC 目标测试代码已通过交叉检查。
  交叉检查使用 `blake3/pure` 和 Clang/MinGW C 头文件；不是原生 MSVC 链接证据。
- 完整 `muxflow-gpui` Windows MSVC 目标交叉检查通过（Debug；未链接或执行 EXE）。
- Linux `desktop-core` 回归通过 332 项（3 项 opt-in 忽略），共享 helper 通过 11 项。
- Unix host 的 helper 传输测试通过 6 项；WSL 打包回归通过 18 项。
- Windows 实机测试、中文 IME / DPI / 文件对话框交互和原生分发包验收尚未执行。

以上是当时的本地交叉检查记录；Windows 原生 CI 的后续结果见下节。

## 原生 EXE 构建记录

2026-12-14（北京时间），[Windows Actions 构建与启动回归](https://github.com/kinozzzzz/muxflow/actions/runs/49225273283)
已全部通过。源码 revision 为 `f0faaad0a4fed6f741ada60fc98a9aa8676a1051`，
构建分支为 `kinozzzzz/muxflow:build/windows-native-20261213`。

- Windows `portable` 检查通过；`desktop-core` 223 项通过、1 项忽略，`remote-helper` 7 项通过。
- 使用固定 Rust 1.97.1、MSVC 和 Windows SDK，完成 `x86_64-pc-windows-msvc` Release 检查和真实 EXE 链接。
- [下载修复版 EXE 压缩包](https://github.com/kinozzzzz/muxflow/actions/runs/49225273283/artifacts/16723656416)，
  内含 `muxflow-gpui.exe`、`BUILD.json`、`SHA256SUMS`、`STARTUP_CHECK.json` 和使用说明；artifact 保留至 2026-12-28 北京时间。
- Windows Server 2022 runner 的真实 DirectWrite 后端解析了全部 10 个内嵌字体变体，
  字形测量通过，输出 `MUXFLOW_FONT_CHECK_OK`，stderr 为空。
- 实际 EXE 成功创建顶层窗口，保持运行后正常关闭，退出码为 0，stderr 为空。
  `STARTUP_CHECK.json` 中 `nativeFonts`、`windowOpenedAndClosed` 均为 `passed`。
- EXE SHA256：`c6f755b2687f50b2cd9b169b64ca84a4da8b52ca15452b0daf0f7bb7c4d1d49b`。
- 包含先前远端 POSIX 路径验证、Windows 目录句柄共享约束、重命名缓冲区及测试夹具修复，
  并修复了 Windows 上 Inter 字体族名称导致的启动 panic；旧 `024e4596` 构建应替换。
- `guiAcceptance` 仍为 `not_run`，`distributionReady` 仍为 `false`。
  这次结果证明原生构建、后端及窗口启动回归通过；用户 Windows 11 实机、中文 IME、
  DPI、完整窗口交互、安装器及签名仍待验收。

开发版安装远端 helper 时，仍需提供同源码 revision 构建的 helper 文件，见前文
`ADE_HOST_HELPER_<TARGET>_PATH` 配置；EXE 压缩包不包含远端 helper。

## 启动时字体崩溃的定位

旧 revision `024e4596b5579ef739cee1beb4e3345b41c3b7cd` 在 Windows 11 上出现
退出码 101，stderr 为 `embedded font family "Inter Variable" was not registered`。
这是程序内嵌字体的名称匹配问题，无需在系统中额外安装 Inter。
字体保留了 `STAT` 表的光学尺寸 `Text`；DirectWrite 的 WWS 匹配使用
`Inter Variable Text`，而 Linux/macOS 继续使用 `Inter Variable`。
启动检查现在验证实际字体解析结果，并拒绝回退到 Segoe UI 等系统字体。

下载的修复版也支持独立字体诊断（使用 PowerShell，日志写入当前目录）：

```powershell
$dir = (Get-Location).Path
$p = Start-Process -FilePath "$dir\muxflow-gpui.exe" -ArgumentList '--check-fonts' `
    -WorkingDirectory $dir -PassThru `
    -RedirectStandardOutput "$dir\fonts-stdout.log" `
    -RedirectStandardError "$dir\fonts-stderr.log"
$null = $p.Handle
if ($p.WaitForExit(30000)) {
    $p.WaitForExit()
    "ExitCode=$($p.ExitCode)"
} else {
    "字体检查超时，进程 PID=$($p.Id)"
}
Get-Content "$dir\fonts-stdout.log", "$dir\fonts-stderr.log"
```

成功时退出码为 0，stdout 最后一行为 `MUXFLOW_FONT_CHECK_OK`。
此命令只检查原生字体；完整启动回归仍需运行上述 `test-windows-startup.ps1`。
