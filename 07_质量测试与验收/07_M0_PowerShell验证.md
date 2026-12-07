# M0 PowerShell 验证清单

2026-11-20 补注：原 Release 路径现在是 M1 候选。下文第 3 步描述的是历史 M0 默认入口；验证当前默认入口请在干净便携目录按 [M1 第 1 步](08_M1_Win10验证.md)操作，启动模式现为 `mode=platform`。本清单的开发模式进程探针仍可从第 4 步起验证，产物散列以 RUNBOOK 的当前批次为准。

**Windows 10 x64 运行验收：待用户验证。** 本轮验收采用 Longbridge GPUI Kit 0.10.0 的 Release Host 和独立示例程序。先按第 1 步核对本次迁移的构建记录，再启动程序。Windows 11 x64 仍为项目支持目标，本轮未执行。验收覆盖 G0-01 的 Host 窗口、G0-07 的进程退出和 G0-11 的基本绘制观察。Manifest 导入、动作调用与结果投递在 M1 验证。[Gate0 用例](04_Rust_GPUI_Gate0实施验收清单.md)

快速查看时，双击桌面「LesPortal」打开平台主窗口。完全退出后，[从命令行打开开发模式](../RUNBOOK.md#从命令行打开开发模式)，再点击「启动示例进程」。需要保存日志和核对 PID 时，先退出当前 Host，再按下文的 A、B 终端步骤执行。

## 1. 选取本次构建的两个程序

本机产物目录为 `D:\Program\code\LesPortal\target\x86_64-pc-windows-msvc\release`。本次验收使用其中的 `lesportal-host.exe` 与 `lesportal-example.exe`。Host 使用的 `gpui-pre-windows 0.3.12` 在 Release 构建时编译 HLSL 并嵌入着色器字节。运行端使用普通 PowerShell。[该版本对应的 Windows 构建源码](https://github.com/zed-industries/zed/blob/d2a4fb6ded7c470be25d1541281da3882495b65b/crates/gpui_windows/build.rs)

在同一普通用户会话打开两个 PowerShell 终端。在 A 中运行以下代码，将本机产物目录作为工作目录。B 用于观察进程。

```powershell
$binDir = 'D:\Program\code\LesPortal\target\x86_64-pc-windows-msvc\release'
Set-Location -LiteralPath $binDir -ErrorAction Stop
$hostExe = (Resolve-Path -LiteralPath '.\lesportal-host.exe' -ErrorAction Stop).Path
$exampleExe = (Resolve-Path -LiteralPath '.\lesportal-example.exe' -ErrorAction Stop).Path
$evidence = Join-Path $env:TEMP ('LesPortal-M0-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory -Path $evidence -ErrorAction Stop | Out-Null
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$env:RUST_BACKTRACE = '1'
Get-FileHash -Algorithm SHA256 -LiteralPath $hostExe, $exampleExe |
    Export-Csv -LiteralPath (Join-Path $evidence 'hashes.csv') -NoTypeInformation -Encoding utf8
Import-Csv -LiteralPath (Join-Path $evidence 'hashes.csv') | Format-List
$evidence
```

预期输出两个 EXE 的绝对路径与 SHA-256，最后一行是本次证据目录。将本机两个 EXE 的散列分别与构建记录中同名文件的 SHA-256 核对。若 `Resolve-Path` 报错，回传缺失文件的完整路径。[构建记录](../RUNBOOK.md)

## 2. 记录运行环境

在 A 中采集本机环境。保存带实际版本号的 `environment.txt`，通过两个 EXE 的散列与构建记录关联。

```powershell
& {
    Get-Date -Format o
    Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, BuildNumber, OSArchitecture | Format-List
    Get-CimInstance Win32_Processor | Select-Object Name, Architecture | Format-List
    Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' | Select-Object DisplayVersion, CurrentBuildNumber, UBR | Format-List
    Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion, DriverDate | Format-List
} | Out-File -FilePath (Join-Path $evidence 'environment.txt') -Encoding utf8
Get-Content -LiteralPath (Join-Path $evidence 'environment.txt') -Encoding utf8
```

另记每块屏幕的分辨率、缩放百分比、主屏及相对排列、窗口所在屏幕、是否远程桌面、实际权限和网络状态。x64 CPU 的 `Architecture` 为 `9`。源码修订、Rust/GPUI、MSVC/SDK 以及构建模式以构建负责人的同批记录为准。[运行与构建记录](../RUNBOOK.md)

## 3. 先启动默认空 Host

在 A 中启动。前台命令会占用该终端，直到关闭窗口。

```powershell
& $hostExe 2>&1 | Tee-Object -FilePath (Join-Path $evidence 'host-empty.log')
"Host exit code = $LASTEXITCODE" | Tee-Object -FilePath (Join-Path $evidence 'host-empty.log') -Append
```

预期 A 出现 `role=host`、`host_pid`、`event=host_started mode=empty`。标题为“LesPortal 主窗口”，窗口内能读到“当前没有已加载的插件”，没有启动示例的按钮。记下 Host 的 PID，调整窗口大小并检查文字重绘。若有不同 DPI 的屏幕，拖到另一屏记录文字和布局。若需记录 G0-01 的断网启动断言，可在依赖和构建产物齐备后断网执行此步骤。

在 B 中核对这个 Host 没有示例子进程。

```powershell
$ErrorActionPreference = 'Stop'
$evidenceDir = Read-Host '粘贴终端 A 输出的本次证据目录路径'
Start-Transcript -Path (Join-Path $evidenceDir 'process-record.txt')
$emptyHostId = [int](Read-Host '输入 A 中本次空 Host 的 PID')
Get-Process -Id $emptyHostId | Select-Object Id, ProcessName
@(Get-CimInstance Win32_Process -Filter "ParentProcessId = $emptyHostId AND Name = 'lesportal-example.exe'").Count
```

预期显示 `lesportal-host` 和计数 `0`。点主窗口右上角 ×，A 返回命令行并输出退出码 `0`。

## 4. 指定本地示例，在已打开的 Host 窗口启动它

在 A 中运行。保留此窗口直到第 6 步。

```powershell
& $hostExe --dev-plugin $exampleExe 2>&1 | Tee-Object -FilePath (Join-Path $evidence 'host-dev.log')
"Host exit code = $LASTEXITCODE" | Tee-Object -FilePath (Join-Path $evidence 'host-dev.log') -Append
```

预期窗口起初仍为空，在开发模式下显示 GPUI Kit 的“启动示例进程”按钮。将鼠标移入再移出按钮，检查标签清晰可读、悬停操作不会启动进程。在点击前把新 Host 的 PID 填入 B。

```powershell
$devHostId = [int](Read-Host '输入 A 中本次开发 Host 的 PID')
$examplePath = (Import-Csv -LiteralPath (Join-Path $evidenceDir 'hashes.csv') |
    Where-Object { [IO.Path]::GetFileName($_.Path) -eq 'lesportal-example.exe' }).Path
function Get-M0Example {
    Get-CimInstance Win32_Process -Filter "ParentProcessId = $devHostId AND Name = 'lesportal-example.exe'" |
        Where-Object {
            $observed = $_.ExecutablePath
            if ($observed -and $observed.StartsWith('\\?\')) { $observed = $observed.Substring(4) }
            $observed -eq $examplePath
        }
}
@(Get-M0Example).Count
```

预期计数为 `0`。单击“启动示例进程”一次，预期按钮收起，窗口显示“示例进程正在运行”和一个插件 PID。A 应出现 Host 的 `event=plugin_started` 和子进程的 `role=plugin`、`event=started`。核对两者的 `plugin_pid` 与窗口一致。时间字段 `time_unix_ms` 是自 Unix 纪元起的毫秒数。保持该进程运行，在 B 确认这次点击只创建一个示例进程，保留返回的进程对象供第 5 步使用。

```powershell
$first = @(Get-M0Example)
if ($first.Count -ne 1) { throw "预期本次 Host 下有一个指定示例，实际为 $($first.Count)" }
$first | Format-List Name, ExecutablePath, ProcessId, ParentProcessId, CreationDate
```

将 `ProcessId` 与日志中的插件 PID 对照，`ParentProcessId` 应等于 `$devHostId`。两者不同，且可执行路径为第 1 步选定的示例。记录这两个 PID。

## 5. 手动结束示例，在同一个 Host 内再次启动

在 B 中执行。命令只选中第 4 步捕获的、此 Host 下的指定程序。

```powershell
$current = @(Get-M0Example)
if ($current.Count -ne 1 -or $current[0].ProcessId -ne $first[0].ProcessId -or $current[0].CreationDate -ne $first[0].CreationDate) {
    throw '子进程身份已变化，请重新核对 PID'
}
Stop-Process -Id $current[0].ProcessId -Force -ErrorAction Stop
```

预期 A 中 Host 的 `event=plugin_exited` 记录该 PID 的退出时间和操作系统返回的退出状态。窗口显示“示例进程已退出”和该 PID，“启动示例进程”按钮重新出现。将焦点切回 Host，拖动窗口边缘，再按一次 Enter（也可再次点击按钮）。预期 Host PID 保持原值，窗口响应输入，显示“示例进程正在运行”和本次 PID，A 产生又一条启动记录。在 B 记录本次创建时间和 PID。

```powershell
$second = @(Get-M0Example)
if ($second.Count -ne 1) { throw '第二次启动后未观察到指定示例进程' }
$second | Format-List Name, ProcessId, ParentProcessId, CreationDate
$secondId = $second[0].ProcessId
```

## 6. 保持第二个示例运行，正常关闭 Host

点 Host 窗口右上角 ×。预期 Host 记录 `event=plugin_stop_requested`，第二个示例在标准输入关闭后记录 `event=stdin_closed`，Host 记录该 PID 的 `event=plugin_exited`，状态对应退出码 `0`。最后应出现 `event=host_exited exit_code=0`，A 返回 PowerShell。如出现 `event=plugin_force_stop_requested`，保留该段日志并单列为协作退出异常。等 A 返回后，在 B 运行以下代码。若关窗后 A 一直挂起，也可直接用 B 查看仍在运行的进程。

```powershell
@(Get-CimInstance Win32_Process -Filter "ProcessId = $devHostId AND Name = 'lesportal-host.exe'").Count
@(Get-M0Example | Where-Object { $_.ProcessId -eq $secondId -and $_.CreationDate -eq $second[0].CreationDate }).Count
Stop-Transcript
```

预期依次为 `0`、`0`。将两次启动及退出日志、CIM 父子关系和最后两个计数与系统记录放在一起。

## 失败时回传什么

| 发生位置 | 请回传的最小信息 |
| --- | --- |
| 安装、解析或构建 | 系统与环境记录、执行目录和命令、退出码、锁文件散列（若已生成）；构建日志中第一条报错前后的上下文，直至最后一项 `Caused by` 或链接器/构建脚本原始输出。可直接附完整构建日志。 |
| 未出现窗口、文字异常、窗口无响应 | 对应的 `host-empty.log` 或 `host-dev.log` 从启动到故障的完整片段，包含 panic、backtrace、图形初始化错误和退出码（若已退出）。注明 OS build、GPU/驱动、DPI、触发输入及截图。若系统先报错而 Host 没有日志，请截下完整错误文字，包括提示缺失的 DLL 名称。 |
| 子进程未启动、手动结束未被观察到、正常关窗后进程残留 | 提供第 4～6 步的操作时间、窗口状态、两次 PID/父 PID/路径/创建时间、Host 启停日志与实际计数。注明 Host 是否自行返回 PowerShell、哪一步开始偏离预期。 |

在本机记录中按步骤注明“通过”“失败”或“未执行”。复测保留原始日志，用新的证据目录记录。

## 附录 · 构建负责人在另一台机器复现

本附录供构建负责人从源码复现 Release 构建或排查构建失败时使用。复制同一版工作区源码和原始 `Cargo.lock`，核对锁文件的 SHA-256。首次获取工具链和依赖需要联网或已备齐的本地缓存。

工具包括 rustup、Visual Studio 2022 或 Build Tools 2022 的「使用 C++ 的桌面开发」工作负载、MSVC v143 x64 和 Windows SDK。本机已确认 VS 2022 17.14.2、MSVC 14.44.35207、SDK 10.0.26100.0。Release 着色器使用 SDK 的 x64 `fxc.exe` 编译。Host 直接依赖 `gpui-kit = "=0.10.0"`，使用其默认的 `component` 和 `assets` 特性及匹配的 `gpui-pre 0.3.12`。示例插件仅依赖 Rust 标准库。打开 **Developer PowerShell for VS 2022**（17.1 或以上），运行以下命令。[GPUI Kit 0.10.0 配置](https://github.com/longbridge/gpui-kit/blob/f697c3133d55c64fa8a5b67926147fb3dadd276d/crates/kit/Cargo.toml) · [工具链 ADR](../10_架构决策记录/ADR-ENG-004_工具链锁定与Windows适配.md) · [Visual Studio 开发者终端](https://learn.microsoft.com/zh-cn/visualstudio/ide/reference/command-prompt-powershell?view=vs-2022)

```powershell
& (Join-Path $env:VSINSTALLDIR 'Common7\Tools\Launch-VsDevShell.ps1') -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
Set-Location -LiteralPath 'D:\Program\code\LesPortal'
$targetTriple = 'x86_64-pc-windows-msvc'
$env:RUSTUP_TOOLCHAIN = '1.98.1-x86_64-pc-windows-msvc'
$sdkVersion = $env:WindowsSDKVersion.TrimEnd('\')
$fxc = Join-Path $env:WindowsSdkDir "bin\$sdkVersion\x64\fxc.exe"
$env:GPUI_FXC_PATH = (Resolve-Path -LiteralPath $fxc -ErrorAction Stop).Path
$buildEvidence = Join-Path $env:TEMP ('LesPortal-build-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory -Path $buildEvidence | Out-Null
$buildEvidence
if (-not (Test-Path -LiteralPath '.\Cargo.lock')) { throw '请先复制本次构建使用的 Cargo.lock' }
Get-FileHash -Algorithm SHA256 -LiteralPath '.\Cargo.lock' | Format-List
```

若该机尚无钉住的 Rust 工具链，执行 `rustup toolchain install 1.98.1-x86_64-pc-windows-msvc --profile minimal`。记录实际工具版本，核对 MSVC 主机和目标均为 `x64` / `amd64`、Rust release 为 `1.98.1`、Rust host 为 `x86_64-pc-windows-msvc`。

```powershell
& {
    "MSVC=$env:VCToolsVersion WindowsSDK=$env:WindowsSDKVersion"
    "MSVC host=$env:VSCMD_ARG_HOST_ARCH target=$env:VSCMD_ARG_TGT_ARCH"
    rustup show active-toolchain
    rustc -Vv
    cargo -V
} 2>&1 | Tee-Object -FilePath (Join-Path $buildEvidence 'toolchain.txt')
cargo build --release --locked --target $targetTriple --target-dir .\target -p lesportal-host 2>&1 |
    Tee-Object -FilePath (Join-Path $buildEvidence 'build-host.log')
if ($LASTEXITCODE -ne 0) { throw "Host 构建失败，Cargo 退出码 $LASTEXITCODE" }
cargo build --release --locked --target $targetTriple --target-dir .\target -p lesportal-example 2>&1 |
    Tee-Object -FilePath (Join-Path $buildEvidence 'build-example.log')
if ($LASTEXITCODE -ne 0) { throw "示例构建失败，Cargo 退出码 $LASTEXITCODE" }
```

预期两次构建各输出 `Finished`，两个 EXE 出现在目标三元组的 release 目录。保存构建日志、源码与锁文件标识、工具版本和产物 SHA-256。向验收执行人提供这两个 EXE 和对应散列，从第 1 步开始记录。
