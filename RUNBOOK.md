# RUNBOOK — 运行与验证手册

> 更新于 2026-12-10。此处提供 Windows x64 音量混音器、脚本动作、中英翻译、AI 基础服务、剪贴板历史、截图插件及配套 Host。M2、M3 和 M4 的发行与验收记录见下方。

## 构建后同步桌面程序

构建前按可执行文件路径确认当前会话中本项目的 `lesportal-desktop.exe` 或 `lesportal-host.exe` 是否在运行。若在运行，记下启动路径、工作目录和参数，退出该实例并等到进程结束，再执行构建命令。

Windows 下，执行构建的 Agent 可按已核实的 PID 和主窗口属性 `LesPortal.Host.ActivationMessage` 定位主线程，向该线程投递 `WM_QUIT`。Host 离开消息循环后会等待服务与写入线程收尾。以原进程句柄结束为准，进程正在收尾时继续等待。[主窗口标识](crates/host/src/single_instance.rs) · [Host 退出流程](crates/host/src/main.rs)

每次本机构建成功产出 Host 后，执行 [桌面同步脚本](scripts/Update-Desktop.ps1)。将本次构建中包含 `lesportal-host.exe` 的目录传给 `-BuildDirectory`。例如在项目根目录使用 M4 产物：

```bat
C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Update-Desktop.ps1 -BuildDirectory target\m4-build\cargo\x86_64-pc-windows-msvc\release
```

脚本将 Host 更新到原桌面便携目录的 `lesportal-desktop.exe`，继续使用该目录下的数据库和插件。桌面只同步打开平台主窗口的「LesPortal」快捷方式。脚本回读该快捷方式，核对启动路径、工作目录、参数和 Host 的 SHA-256。

如果构建前退出了 LesPortal，构建成功并完成适用的桌面同步与校验后，按记录的启动方式重新打开。构建前未运行、构建失败或同步校验失败时，保持关闭。

## 从命令行打开开发模式

要调试示例插件，先完全退出当前运行的 LesPortal，再在包含 `lesportal-host.exe` 和 `lesportal-example.exe` 的构建目录中运行以下命令。

```powershell
.\lesportal-host.exe --dev-plugin .\lesportal-example.exe
```

## 轮盘手势配置页（2026-12-10）

Windows x64 Release Host 已同步到桌面「LesPortal」，按原工作目录以普通模式重新启动。快捷方式实际目标与本次产物的 SHA-256 均为 `C5C41A7B0937A84F121B358A5C404129992453A7FA98A72B372F33F8D3AB0292`。

在 MSVC x64 构建环境使用以下命令复建，再按本页顶部步骤同步桌面程序。

```bat
cargo build --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-host --bins -j 6
```

盘图与列表联动、应用改绑、关闭草稿、明暗主题和键盘操作待用户实机验收。盘外命中、拖动时的绑定、草稿计数和并发保存均有对应的回归用例，命令和预期结果见[配置页验收步骤](04_交互与视觉/09_轮盘手势配置页改版评审.md#7-实施后由用户复核)。

## 动作触发入口（2026-12-10）

桌面「LesPortal」已同步新版 Host 并按原普通模式重启。快捷方式实际目标与本次 Release 产物的 SHA-256 均为 `EB9CF0BE27B0485E8714CB708090A6796A4F353BAB0AD7AF722799F606971CBA`。在「插件管理 → 选择插件 → 提供的动作」可分别勾选命令面板、轮盘手势和快捷键。已有插件可直接设置。[实机验收步骤](04_交互与视觉/08_插件管理页改版评审.md#动作触发入口待用户实机验收)

作者可用[离线 SDK](target/entrypoint-releases/20261210-win-x64/LesPortal-SDK-win-x64.zip)声明动作支持的入口。SDK 包的 SHA-256 为 `CDA815248CDA10994B56C8B7D515A19C19651DE1F2C6095B9885D6E8ECB65C93`，已逐项核对 SDK 可执行文件、打包脚本和指南。[清单示例与兼容范围](sdk/README.md#声明动作支持的触发入口)

本次通过全工作区 Windows x64 Release 全目标类型检查。复建 Host 与 SDK 使用 MSVC x64 环境，构建完成后的桌面同步按本页顶部步骤执行。

```bat
cargo build --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-host -p lesportal-sdk --bins -j 6
```

## 独立窗口阅读底色（2026-12-10）

桌面「LesPortal」已同步本次 Host，按原工作目录和普通模式重新启动。快捷方式目标与构建产物的 SHA-256 均为 `43D11EBEEFDBE5354817322116E8828B3819BA46BC4E9985A7CCF9BBB2BEBFC6`。从快捷键呼出独立命令面板可查看新的结果区。[面板实机验收](04_交互与视觉/04_视觉设计与主题规范.md#主窗口的卡片与控件)

在「插件管理」分别升级以下两包。包内清单和可执行文件均已与源码清单及 Release 产物核对。

| 插件包 | ZIP SHA-256 | 用户实机验收 |
| --- | --- | --- |
| [音量混音器 1.0.1](target/volume-releases/1.0.1/LesPortal-Volume-1.0.1-win-x64.zip) | `7A758B3C3E89EFEC3E0C82DAE80475427D3FCC5913285CA0A80E6EF4AE8F32F0` | [应用列表、焦点与静音状态](plugins/volume/README.md#用户实机验收) |
| [中英翻译 0.3.1](target/translation-releases/0.3.1/LesPortal-Translation-0.3.1-win-x64.zip) | `5B3F8A4AC69F04450BF730B5407CF2083A751B1EE53C9C758AC4BC0304D54C89` | [原文、长译文和实色回退](plugins/translation/README.md#用户实机验收) |

本批在 MSVC x64 环境的构建命令为 `cargo build --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target/m4-build/cargo -p lesportal-host -p lesportal-volume -p lesportal-translation -j 6`。插件按下方「音量混音器 1.0.0」的打包命令替换清单、程序和输出路径。

## 剪贴板历史 1.0.2

在「插件管理 → 剪贴板历史 → 选择升级 ZIP」导入 [Windows x64 升级包](target/clipboard-releases/1.0.2/LesPortal-Clipboard-1.0.2-win-x64.zip)。此次更新历史窗口，可以继续使用已安装的 Host。升级后重新呼出窗口，核对图文混排、窄窗及跨分类勾选。[实机验收步骤与预期](plugins/clipboard/README.md#用户实机验收)

ZIP 的 SHA-256 为 `E2228B314E583DF18B9A722A1F397D5FD9988A0DC7BACD2270643F97E28A7E78`。包内清单与仓库文件逐字节一致，程序的 SHA-256 与本次 Windows x64 Release 产物一致。

在项目根目录的 MSVC x64 环境构建，使用已有 SDK 打包到新的 ZIP 路径。

```bat
cargo build -p lesportal-clipboard --bin lesportal-clipboard --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -j 6
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Plugin.ps1 -Manifest plugins\clipboard\package\manifest.json -Executable target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-clipboard.exe -OutputZip target\clipboard-releases\rebuild\LesPortal-Clipboard-1.0.2-win-x64.zip -Sdk target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-sdk.exe
```

## 脚本动作 1.3.0

在「插件管理 → 脚本动作」选择升级，导入 [1.3.0 Windows x64 插件 ZIP](target/script-actions-releases/1.3.0/LesPortal-Script-Actions-1.3.0-win-x64.zip)，查看新增的前台按键权限。新装用户可在插件管理中导入同一文件。其他电脑先更新[配套 Host](target/script-actions-releases/1.3.0/LesPortal-Host-win-x64.zip)。[归档 SHA-256](target/script-actions-releases/1.3.0/SHA256SUMS.txt)

打开「插件设置 → 脚本动作」，选择「新建动作 → 发送快捷键」。桌面验收覆盖三个入口、切窗取消、快捷键冲突和新旧动作包。[使用方法与预期结果](plugins/script-actions/README.md#用户实机验收)

## 脚本动作 1.2.0

本版需要配套 Host 和脚本插件。在「插件管理 → 脚本动作」选择升级，导入 [1.2.0 Windows x64 插件 ZIP](target/script-actions-releases/1.2.0/LesPortal-Script-Actions-1.2.0-win-x64.zip)。升级后从侧栏「插件设置 → 脚本动作」进入列表。其他电脑可使用[含按钮圆角修正的配套 Host ZIP](target/script-actions-releases/1.2.0/LesPortal-Host-settings-win-x64.zip)。[用户实机验收步骤](plugins/script-actions/README.md#用户实机验收)

修订版 Host ZIP 的 SHA-256 为 `34220D0768935B1583116F6B1EDDA56E497E25B9FCFC85FBD75A71F7D6EB2BF8`。已核对归档中的程序、桌面「LesPortal」快捷方式的实际目标与本次构建，SHA-256 均为 `D28C106E893D53302055D70019D37E4127C4CD6DB1A210CEF48DB11677A6E72D`。已按原启动路径和工作目录恢复普通模式。自动化和界面测试由用户执行。[1.2.0 插件和初版 Host 的归档校验和](target/script-actions-releases/1.2.0/SHA256SUMS.txt)

在 MSVC x64 环境执行以下命令可复建。SDK 校验并打包清单和插件程序，打包时使用新的 ZIP 路径。Host 按本页「构建后同步桌面程序」同步。

```bat
cargo build --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-host -p lesportal-script-actions -p lesportal-sdk -j 6
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Plugin.ps1 -Manifest plugins\script-actions\package\manifest.json -Executable target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-script-actions.exe -OutputZip target\script-actions-releases\rebuild\LesPortal-Script-Actions-1.2.0-win-x64.zip -Sdk target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-sdk.exe
```

## 脚本动作 1.1.1

在「插件管理」为脚本动作选择升级并选取 [1.1.1 Windows x64 ZIP](target/script-actions-releases/1.1.1/LesPortal-Script-Actions-1.1.1-win-x64.zip)。支持从 1.0.0 和 1.1.0 升级，继续使用 [1.0.0 配套 Host](#脚本动作-100)。清理在插件生效后自动进行。[发行包校验和](target/script-actions-releases/1.1.1/SHA256SUMS.txt) · [文件保存与实机验收](plugins/script-actions/README.md#用户实机验收)

ZIP 的 SHA-256 为 `7A3B77A886582B13E6324B60B53922BB70E3A1AF475A0B82755C9A1E3C1D45AA`。包内清单与仓库清单一致，可执行文件与 Release 产物一致。两项回归用例已通过静态编译检查，实际运行与桌面验收由用户执行。

在项目根目录的 MSVC x64 环境复建插件，并使用已有 SDK 打包。指定新的 ZIP 输出路径。

```bat
cargo build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-script-actions --bin lesportal-script-actions -j 6
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Plugin.ps1 -Manifest plugins\script-actions\package\manifest.json -Executable target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-script-actions.exe -OutputZip target\script-actions-releases\rebuild\LesPortal-Script-Actions-1.1.1-win-x64.zip -Sdk target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-sdk.exe
```

## 脚本动作 1.1.0

已安装 1.0.0 的用户在「插件管理」为脚本动作选择升级，选取 [1.1.0 Windows x64 ZIP](target/script-actions-releases/1.1.0/LesPortal-Script-Actions-1.1.0-win-x64.zip)。首次安装可直接导入该 ZIP，信任并启用插件。继续使用 [1.0.0 配套 Host](#脚本动作-100)。在命令面板打开「管理脚本动作」，用「导入…」「导出…」交换动作包或普通脚本文件。[发行包 SHA-256](target/script-actions-releases/1.1.0/SHA256SUMS.txt) · [导入导出说明](plugins/script-actions/README.md#分享迁移和导入脚本) · [逐项实机验收](plugins/script-actions/README.md#用户实机验收)

本次插件 ZIP 的 SHA-256 为 `317CAF4027CC1F02F88C03D6804697015BD44F31B26B0F3D12CDE36E5EE81F1B`。包内清单与仓库清单一致，可执行文件与 Windows x64 Release 产物一致。升级与导入导出的实际运行结果待用户验收。

在项目根目录的 MSVC x64 环境使用已有 SDK 复建。打包时指定新的 ZIP 路径。

```bat
cargo build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-script-actions --bin lesportal-script-actions -j 6
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Plugin.ps1 -Manifest plugins\script-actions\package\manifest.json -Executable target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-script-actions.exe -OutputZip target\script-actions-releases\rebuild\LesPortal-Script-Actions-1.1.0-win-x64.zip -Sdk target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-sdk.exe
```

## 脚本动作 1.0.0

本机桌面两个 LesPortal 入口均已同步配套 Host，目标文件和构建产物的 SHA-256 均为 `46BA2E8F89FF54584BF9970032AA41B814E49821F3A7B59355216A558E22D337`。完全退出并重新打开 LesPortal 后，在「插件管理」导入[脚本动作 Windows x64 ZIP](target/script-actions-releases/1.0.0/LesPortal-Script-Actions-1.0.0-win-x64.zip)，信任并启用，然后搜索「管理脚本动作」。其他机器可使用[配套 Host ZIP](target/script-actions-releases/1.0.0/LesPortal-Host-win-x64.zip)。[发行包校验和](target/script-actions-releases/1.0.0/SHA256SUMS.txt) · [操作与用户实机验收](plugins/script-actions/README.md#用户实机验收)

在 MSVC x64 构建环境用以下命令复建，并按本页「构建后同步桌面程序」更新桌面入口。打包脚本要求新的 ZIP 路径。

```bat
cargo build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-host -p lesportal-sdk -p lesportal-example --bins -j 6
cargo build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-script-actions --bin lesportal-script-actions -j 6
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Plugin.ps1 -Manifest plugins\script-actions\package\manifest.json -Executable target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-script-actions.exe -OutputZip target\script-actions-releases\rebuild\LesPortal-Script-Actions-1.0.0-win-x64.zip -Sdk target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-sdk.exe
```

## 音量混音器 1.0.0

在 LesPortal 的「插件管理」导入[音量混音器 Windows x64 ZIP](target/volume-releases/1.0.0/LesPortal-Volume-1.0.0-win-x64.zip)，启用后可将 `volume.mixer` 绑定到轮盘和全局快捷键。ZIP 的 SHA-256 为 `6395C378BABA531696BE90D08E595F842FBDF1BF564877381F2F50BA3FDB6248`。包内清单和可执行文件已分别与源码清单和 Windows x64 Release 产物核对 SHA-256。[实机操作与预期结果](plugins/volume/README.md#用户实机验收)

本次仅构建插件。使用已有离线 SDK 时，可在项目根目录的 MSVC x64 环境执行以下命令复建。为每次打包指定新的 ZIP 路径。

```bat
cargo build -p lesportal-volume --bin lesportal-volume --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -j 6
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Plugin.ps1 -Manifest plugins\volume\package\manifest.json -Executable target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-volume.exe -OutputZip target\volume-releases\rebuild\LesPortal-Volume-1.0.0-win-x64.zip -Sdk target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-sdk.exe
```

## 浏览器操作 1.0.0

从本批桌面入口启动 Host，在插件管理中导入并启用[浏览器操作 ZIP（Windows x64）](target/browser-releases/1.0.0/LesPortal-Browser-1.0.0-win-x64.zip)。插件 ID 为 `org.lesportal.browser`，ZIP 的 SHA-256 为 `710E0658A7011E382BFDCE2D6B787C928F3EE4EF5248EE013CA56DF783328FE5`。包内的 `manifest.json`、`lesportal-browser.exe` 已与源码清单及 Release 产物逐项比对。旧 Host 的导入兼容提示会列出缺少的 `input.foregroundChord`。

已回读桌面「LesPortal」的 `target\x86_64-pc-windows-msvc\release\lesportal-desktop.exe` 和「LesPortal 开发模式」的 `target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-host.exe`，两者与最终构建产物的 SHA-256 均为 `EEBDA293E867385C38557783A3A6F641C04D8C625695651BA1393264434A5AA7`。开发模式参数指向同一构建目录的 `lesportal-example.exe`。功能及原生界面待用户验收。

在项目根目录的 MSVC x64 环境执行以下命令可离线复建。打包时指定新的输出路径。[八项动作、三个入口与切窗验收](plugins/browser/README.md#用户实机验收)

```bat
cargo build -p lesportal-browser -p lesportal-host -p lesportal-sdk -p lesportal-example --bin lesportal-browser --bin lesportal-host --bin lesportal-sdk --bin lesportal-example --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -j 6
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Plugin.ps1 -Manifest plugins\browser\package\manifest.json -Executable target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-browser.exe -OutputZip target\browser-releases\rebuild\LesPortal-Browser-1.0.0-win-x64.zip -Sdk target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-sdk.exe
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Update-Desktop.ps1 -BuildDirectory target\m4-build\cargo\x86_64-pc-windows-msvc\release
```

## 中英翻译 0.3.0

在「插件管理」导入[翻译插件 0.3.0（Windows x64）](target/translation-releases/0.3.0/LesPortal-Translation-0.3.0-win-x64.zip)。面板、轮盘和原快捷键都打开同一个窗口。勾选「平台 AI」和「有道词典」后输入原文并按 `Ctrl+Enter`，预期同窗分别显示两路结果。单独取消、重试及记住选择的操作见[实机验收](plugins/translation/README.md#用户实机验收)。两种来源的接入条件沿用插件说明。

构建沿用下方 Windows x64 离线 Release 命令，仅重新打包插件。[归档校验和](target/translation-releases/0.3.0/SHA256SUMS.txt)

## 中英翻译 0.2.0

在「插件管理」导入或升级[中英翻译 0.2.0（Windows x64）](target/translation-releases/0.2.0/LesPortal-Translation-0.2.0-win-x64.zip)。已使用 0.1.0 配套 Host 的桌面可直接导入，有道动作独立于 AI 设置。原 AI 快捷键和轮盘绑定沿用旧动作 ID。

在面板输入 `take off`，选择「有道查词（使用面板输入的文字）」查询短语。使用前请核实有道对该接入方式的授权。双向整句、未收录、网络故障和切换来源均待用户按[翻译插件验收表](plugins/translation/README.md#用户实机验收)核对。

本次仅构建翻译插件。命令为 `cargo build -p lesportal-translation --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target/m4-build/cargo`。SDK 打包时已校验清单、动作契约和可执行文件，归档中的两个成员均与本次产物逐项核对 SHA-256。[归档校验和](target/translation-releases/0.2.0/SHA256SUMS.txt)

## 中英翻译 0.1.0

从桌面重新打开本次 Host，在插件管理里导入并启用[翻译插件 0.1.0](target/translation-releases/0.1.0/LesPortal-Translation-0.1.0-win-x64.zip)。已配置平台 AI 的用户可直接使用。首次配置时，先导入并启用[官方 AI 文本服务提供者](target/ai-releases/20261202-win-x64/LesPortal-AI-Provider-0.1.0-win-x64.zip)，再在「平台设置 → AI 服务」保存连接、模型和 Key 并设为默认。其他机器可使用[配套空平台 Host](target/translation-releases/0.1.0/LesPortal-Host-win-x64.zip)。

呼出命令面板，粘贴一句英文或带空行的段落，执行「翻译文本（使用面板输入的文字）」，预期直接打开窗口并翻译面板原文。只搜完整动作名时仍可从原选区或手动输入开始。实机上的段落保留、重复呼出、默认模型回复和取消由用户按[验收表](plugins/translation/README.md#用户实机验收)核对。

工作区已完成 Windows x64 Release [全目标类型检查](target/m4-build/translation-check.log)和[发行构建](target/m4-build/translation-release.log)。已将两个 ZIP 的全部成员与本次构建或源码清单逐项比对 SHA-256。桌面「LesPortal」和「LesPortal 开发模式」已回读核对，启动目标的 Host SHA-256 均为 `C69B89796F379D69F3920B045B66BA4AA1DCE0731B8C3217102D5B8F41EBE2B1`。[归档哈希](target/translation-releases/0.1.0/SHA256SUMS.txt) · [桌面快捷方式目标](target/m4-build/translation-desktop.log)

## 短右键回放 2026-12-02

工作区已通过 Windows x64 Release 全目标类型检查并完成构建。同步后回读「LesPortal」和「LesPortal 开发模式」的启动路径、工作目录与参数，两者实际启动的 Host 与本次构建的 SHA-256 均为 `93BA2FA6BF687E0A526F419A3615D173134A93A60582C003A555C4F9CF145709`。[类型检查](target/m4-build/right-click-check.log) · [构建记录](target/m4-build/right-click-release.log) · [桌面同步记录](target/m4-build/right-click-desktop.log)

新增回归用例已编译，执行结果与原生界面表现待验收。可在托盘菜单仍打开时右键另一图标，核对 Windows 处理第二次点击时是否出现 LesPortal 告警。短右键回放的失败或过期记录保存在便携目录的 `data/platform/wheel-errors.log`。[验收步骤与预期](RISKS.md#短右键的系统分发与定向补发2026-12-02)

## AI 基础服务 2026-12-02

本机完全退出 LesPortal 后从桌面重新打开。到插件管理导入并启用 [AI 文本服务提供者 0.1.0](target/ai-releases/20261202-win-x64/LesPortal-AI-Provider-0.1.0-win-x64.zip)。从「平台设置 → AI 服务」添加 DeepSeek 或兼容服务，保存地址、模型和自己的 Key，点击「设为默认」。点击「验证模型」会发送一次可能计费的固定短请求。业务插件共用所选的默认连接。

- [独立 SDK 示例 0.1.0](target/ai-releases/20261202-win-x64/LesPortal-AI-SDK-Example-0.1.0-win-x64.zip) 含全文、流式和一次性后台调用的验收动作。只需配置基础服务时可只导入提供者。
- [离线 SDK](target/ai-releases/20261202-win-x64/LesPortal-SDK-win-x64.zip) 含插件生成器、打包脚本和接入指南。其他电脑可使用[配套空平台 Host](target/ai-releases/20261202-win-x64/LesPortal-Host-win-x64.zip)。
- 本次采用 SQLite v12。现有设置与离线动作保留。Key 使用当前 Windows 用户的 DPAPI 保护，便携数据移至其他用户后可重新填写。网络适配所用第三方库、锁定版本和维护记录见[提供者依赖说明](plugins/ai-provider/README.md#锁定依赖)。

工作区已通过 Windows x64 Release 离线全目标类型检查并完成构建。四个归档中的程序、清单、脚本和指南均已按文件名和 SHA-256 回读核对。普通与开发模式两个桌面入口指向的 Host SHA-256 均为 `12CCF733E987607B2AADA638C8D625B0B6E8CC14B3DFF4EC4DEE6D2ECC55BEDC`。[发行包 SHA-256](target/ai-releases/20261202-win-x64/SHA256SUMS.txt)

**用户实机验收**

| 操作 | 预期结果 |
| --- | --- |
| 分别保存 DeepSeek 和带路径前缀的兼容连接。断网重开，恢复网络后主动验证两个模型 | 配置可离线编辑，各连接分别使用自己的地址、模型和 Key。使用无效 Key 可看到失败原因和执行 ID |
| 导入 SDK 示例并调用全文、流式。在一次较长的生成中切换默认连接、取消任务，再发起下一次 | 全文有最终结果，流式片段数大于零。在途请求仍归原连接，取消后停止交付，新请求采用新默认值 |
| 开启示例的常规后台运行，安排一次后台调用。再分别授权和撤销后台 AI 后重复 | 独立授权关闭时显示 `AI_BACKGROUND_DENIED`，授权后显示 `completed`，撤销后新调用再次被拒绝 |
| 在便携副本中更换已保存连接的服务地址，再停用提供者。用另一 Windows 用户打开该副本 | 更换地址需要重新输入 Key。停用只影响 AI 能力。其他 Windows 用户需要为原连接重填可解密的 Key |
| 为消费插件开启任务详情留存，用合成文本发起一次调用并检查任务详情、日志及导出诊断 | 可按执行 ID 找到模型调用和失败步骤。任务历史及诊断不含消息、回复正文或 Key |
| 用亮、暗主题编辑连接，以 Tab 切换各字段，分别查看选中的默认连接和已保存的 Key | 正文、辅助说明、选中态和焦点清晰，已保存的 Key 仅显示配置状态 |

用户可在 Windows x64 MSVC 开发命令行执行以下回归，预期全部通过。真实联网、原生界面与取消效果由用户操作验收。[SDK 验收](sdk/README.md#使用平台-ai-服务) · [上游错误与断流验收](plugins/ai-provider/README.md#用户实机验收)

```bat
cargo test -p lesportal-host --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo ai_
cargo test -p lesportal-host --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo switch_and_delete_default_without_forwarding_old_key
cargo test -p lesportal-ai-provider --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo
```

## 插件窗口前台交接 2026-12-01

本机完全退出 LesPortal 后，从桌面快捷方式重新打开。在「插件库 → 剪贴板历史 → 选择升级 ZIP」导入 1.0.1。安装截图的用户选择与原阶段对应的 0.x.9。需要持续采集剪贴板时在插件管理中检查本代后台授权。历史数据使用原便携目录。其他电脑从配套空平台 Host 启动，分别导入需要的插件。

| Windows x64 发行文件 | 用途 |
| --- | --- |
| [剪贴板历史 1.0.1](target/foreground-releases/20261201-win-x64/LesPortal-Clipboard-1.0.1-win-x64.zip) | 修复从浏览器上方的命令面板再次呼出时，历史浮窗可能落在浏览器后面的问题 |
| [配套 Host](target/foreground-releases/20261201-win-x64/LesPortal-Host-win-x64.zip) | 命令面板、轮盘、快捷键的窗口交接与本地诊断 |
| [标注截图 0.1.9](target/foreground-releases/20261201-win-x64/LesPortal-Screenshot-0.1.9-win-x64.zip) · [离线识别 0.2.9](target/foreground-releases/20261201-win-x64/LesPortal-Screenshot-0.2.9-win-x64.zip) · [长截图 0.3.9](target/foreground-releases/20261201-win-x64/LesPortal-Screenshot-0.3.9-win-x64.zip) · [含录屏完整版 0.4.9](target/foreground-releases/20261201-win-x64/LesPortal-Screenshot-0.4.9-win-x64.zip) | 入口退场并完成桌面重绘后取屏，光标屏的框选层接收键盘输入 |
| [窗口示例 0.1.1](target/foreground-releases/20261201-win-x64/LesPortal-Example-0.1.1-win-x64.zip) · [离线 SDK](target/foreground-releases/20261201-win-x64/LesPortal-SDK-win-x64.zip) | 在命令面板调用「打开示例窗口」或用 `lesportal-sdk new window` 创建插件 |

工作区已通过 Windows x64 Release 全目标离线类型检查并完成构建。已逐项核对 8 个 ZIP 的程序、清单、SDK 文件与截图资源。截图四期分别包含 3、22、22、26 项受管文件。普通和开发模式桌面入口均已回读，实际 Host 的 SHA-256 为 `54491B589AD9AD0E5C6E356BC0BCFCFE1EF167938EA3B067F8B46613604CB339`。本次沿用既有依赖。启动提示在 Host 中组合共享窗口、GPUI Kit 标签及取消按钮。[发行包 SHA-256 清单](target/foreground-releases/20261201-win-x64/SHA256SUMS.txt) · [启动提示组件](crates/host/src/library_ui/launch_hint.rs)

**实机验收由用户执行。**

| 操作 | 预期结果 |
| --- | --- |
| 从桌面打开剪贴板，点击任务栏浏览器，再从命令面板呼出剪贴板，直接打字。完全退出 Host 重开后和监听进程运行时各做一次。 | 文字进入剪贴板搜索框。浏览器键盘输入位置没有收到这段文字。 |
| 在同一应用打开 A、B 两个窗口。从 A 分别用命令面板、直达快捷键、轮盘呼出历史，回贴一段合成文字。另试等待期间点 B，或在启动提示按 Esc。 | 正常完成时只有 A 收到文字。主动离开时本次调用取消，迟到窗口不能重新取得前台。 |
| 双屏分别把光标放在两块屏幕，经三个入口调用截图。另将风险策略设为「每次确认」后重复。 | 冻结画面里没有命令面板、轮盘或启动提示。光标屏可直接接收 Esc，退出后两屏恢复。 |
| 从命令面板调用窗口示例，另试其 `init-failure` 与 `crash-before-show` 参数。按任务执行 ID 查看本地 Host 日志。 | 正常示例取得前台。失败回收本次窗口并保留本地记录，界面可再次发起动作。系统拒绝切前台时提示重新呼出。 |
| 在独立便携副本中分别配对新 Host 和旧插件、旧 Host 和新插件。用新版 SDK 模拟已声明前台交接的窗口动作。 | 两种旧组合使用原有开窗方式。模拟器报告 `NO_INTERACTIVE_DESKTOP`。原有剪贴板历史及固定项可查。 |

协议和会话的隔离用例可由用户在 x64 MSVC 环境手工执行。预期全部通过。

```bat
cargo test -p lesportal-protocol --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo foreground_tests
cargo test -p lesportal-host --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo foreground::
```

工作区复建命令为 `cargo build --workspace --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -j 6`。使用 `scripts/Package-Plugin.ps1` 分别打包剪贴板和窗口示例。四期截图及 Host 使用 `python plugins/screenshot/package.py --with-host --output <新的输出目录>`。SDK ZIP 包含本次 SDK 程序、本仓库打包脚本和 SDK 指南。Host 构建完成后按本页顶部的命令同步桌面。[技术接口](sdk/README.md) · [剪贴板验收](plugins/clipboard/README.md#用户实机验收) · [截图验收](plugins/screenshot/README.md#用户实机验收)

## 剪贴板历史 1.0.0

本机从桌面「LesPortal」重新启动已同步的 Host。在「插件库」导入剪贴板插件 ZIP，信任并启用。首次在命令面板搜索「剪贴板历史」，点浮窗中的「管理后台授权」，在 Host 允许该插件后台运行。浮窗显示「正在记录」后，下一次复制才会进入历史。要在另一台 Windows x64 电脑单独安装，可先将配套 Host 解压到可写便携目录再导入插件。

| 发行文件 | ZIP 的 SHA-256 |
| --- | --- |
| [剪贴板历史 1.0.0 独立安装包](target/clipboard-releases/1.0.0/LesPortal-Clipboard-1.0.0-win-x64.zip) | `68ADB695A9B69833F21255A8BE690111C612554AD561FE0BD71690E9EE5A78A5` |
| [配套空平台 Host](target/clipboard-releases/1.0.0/LesPortal-Host-win-x64.zip) | `D1DB6F35CE85A972B56D857A65EB480A8DBC823E50E320D1FBCBF8AEE29D0434` |

工作区全部目标通过 Windows x64 Release 离线类型检查，Host、插件、SDK 和开发入口用的示例已构建。已逐项核对 ZIP 内的文件名、数量及 SHA-256。插件包根目录包含清单和 `lesportal-clipboard.exe`，Host 包根目录只有 `lesportal-host.exe`。两个桌面入口已同步并回读，实际 Host 的 SHA-256 均为 `CB7AAC8DA426005393A8834B46ECC3A5BAEBA75EAD187FF5341E1FC86F8123B6`。

在 Windows x64 MSVC 开发命令行中可用下列命令复建。打包目标使用新的输出目录。重新构建 Host 后按上节命令同步桌面。

```bat
cargo check --workspace --all-targets --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -j 6
cargo build -p lesportal-host -p lesportal-clipboard -p lesportal-sdk -p lesportal-example --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -j 6
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Plugin.ps1 -Manifest plugins\clipboard\package\manifest.json -Executable target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-clipboard.exe -OutputZip target\clipboard-releases\rebuild\LesPortal-Clipboard-1.0.0-win-x64.zip -Sdk target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-sdk.exe
```

本次沿用工作区锁定的依赖版本。5 个隔离数据库回归用例已编译，测试由用户执行。Windows 10/11 的真实窗口焦点、Office 富文本、剪贴板连续变化、文件失效与清理恢复仍待实机验收。[操作、预期结果和回归命令](plugins/clipboard/README.md#用户实机验收)

## 录屏丢弃修复 0.4.8

在「插件库 → 截图 → 选择升级 ZIP」导入 [Windows x64 完整版 0.4.8](target/screenshot-releases/discard-0.4.8-win-x64/LesPortal-Screenshot-0.4.8-win-x64.zip)。本次只更新含录屏的完整版，沿用已安装的 Host。

0.4.7 的两次本机日志都先记录 `RECORDING_MP4_READY`，点丢弃时记录 `MP4_CLEANUP_FAILED` 和 `WIN32_00000020`。预览在正常播放、跳转和暂停后都可能留下正在退出的 FFmpeg。0.4.8 在后台等待解码器退出，才把文件交回给录屏线程。若其他程序仍占用录像，解除占用后可再次丢弃。已在其他位置保存的 MP4 独立于会话清理。

已完成插件全目标 Release 类型检查、离线构建及 ZIP 核对。包内程序与 Release 产物一致，26 个受管资源的长度与 SHA-256 和上一版一致。ZIP 的 SHA-256 为 `c766ba0b89ec2724524d21284ded61bd3038f4969d11512770c073213305665d`。播放中和切换预览状态后立即丢弃、外部文件占用后的重试、按 Esc 保留录像均待用户在 Windows 实机验收。[操作步骤与预期](plugins/screenshot/README.md#用户实机验收)

## 截图插件 0.4.7

在「插件库 → 截图 → 选择升级 ZIP」选对应功能的包。完整版含录屏、长截图、OCR 和二维码。原有动作、快捷键和授权策略继续有效，可信且已启用的插件默认直接执行。

| Windows x64 发行包 | 受管资源 | ZIP 的 SHA-256 |
| --- | ---: | --- |
| [基础截图 0.1.7](target/screenshot-releases/parity-0.4.7-win-x64/LesPortal-Screenshot-0.1.7-win-x64.zip) | 3 | `deaf0b9025fabced93b63467016c314b34ccbba454a48032d4af37e786706ee3` |
| [离线识别 0.2.7](target/screenshot-releases/parity-0.4.7-win-x64/LesPortal-Screenshot-0.2.7-win-x64.zip) | 22 | `0e5705ff3e52a998cb3ba37a45bde3d43278c48747cfb3b0c260a6e71710c5c3` |
| [滚动长截图 0.3.7](target/screenshot-releases/parity-0.4.7-win-x64/LesPortal-Screenshot-0.3.7-win-x64.zip) | 22 | `6b16d3d4fe60524f4005962d50bf93fdfdb2876a577c6df63bbe2184ed1c7065` |
| [完整版（含录屏） 0.4.7](target/screenshot-releases/parity-0.4.7-win-x64/LesPortal-Screenshot-0.4.7-win-x64.zip) | 26 | `e185a0510a262d51a320972bf6e6b12a9a5d1564ced6ed8098dcc3bed53bd11c` |

本次已完成 Windows x64 插件 Release 全目标类型检查和离线构建。四个 ZIP 的程序均与最终构建逐字节一致，19 份原版 SVG 已嵌入。已按阶段逐项核对资源长度和 SHA-256，并核对录屏工具、OCR 模型及更新过的二维码解码器的来源。本次只构建截图插件，沿用现有 Host。

实机可优先核对贴底框选时工具栏的位置、中文输入法落点、OCR 文本行高亮、反色小二维码和录屏预览的保存或丢弃。自动化测试和桌面验收由用户执行。[逐项对照](plugins/screenshot/README.md#与-lestool-的逐项对照) · [步骤与预期结果](plugins/screenshot/README.md#用户实机验收)

## 长截图 0.4.6

本机已启用截图完整版 0.4.5，在「插件库 → 截图 → 选择升级 ZIP」选择 [Windows x64 完整版 0.4.6](target/screenshot-releases/longshot-0.4.6-win-x64/LesPortal-Screenshot-0.4.6-win-x64.zip)。使用第三期功能的设备也可选择[长截图版 0.3.6](target/screenshot-releases/longshot-0.4.6-win-x64/LesPortal-Screenshot-0.3.6-win-x64.zip)。两个包沿用原 Host、插件 ID、动作和权限。

采集按 LesTool 原版的顺序进行。先取首帧，再显示绿色选区边框和「已捕获高度、完成、取消」单行控制条。滚动停稳后比对已有长图尾部，重复帧不追加，内容跳跃可回滚接续。完成后在选区所在屏幕按原始像素预览。复制后可继续另存 PNG 或钉图。默认保存位置为系统「图片」下的 `LesPortal`，长图钉图初始高度最多占工作区八成。

Windows x64 截图插件已通过 Release 全目标类型检查和离线构建。已核对两个 ZIP 内的程序与本次产物一致，按清单逐项核对了受管文件的长度和 SHA-256。0.4.6 ZIP 的 SHA-256 为 `75cd328cce2cf0f93f384ef75d33c076900679987d27b6582a24596a2748e7d3`，0.3.6 ZIP 为 `cdd5f393eb87ef7651eedf99f4c3629b1fd7eb84fb5408306cb1f17054cf54ea`。滚动接缝、双轴预览和混合 DPI 下的窗口仍待用户实机验收。[操作与预期结果](plugins/screenshot/README.md#用户实机验收)

## 截图保存修复 0.4.5

从托盘退出 LesPortal，再从桌面「LesPortal」启动新版 Host，在「插件库 → 截图 → 选择升级 ZIP」安装 [Windows x64 截图完整版 0.4.5](target/screenshot-releases/save-0.4.5-win-x64/LesPortal-Screenshot-0.4.5-win-x64.zip)。其他机器可领取[配套 Host](target/screenshot-releases/save-0.4.5-win-x64/LesPortal-Host-win-x64.zip)。

0.4.4 的一次实机录屏在生成 MP4 后异常退出。Windows 崩溃转储和匹配符号显示，预览的点击回调同步进入 `GetSaveFileNameW`，系统对话框处理消息时再次进入 GPUI，在 `AppCell::borrow_mut` 处触发 panic，进程退出码为 `0xC0000409`。0.4.5 的录屏、截图及长图保存框均在独立 STA 线程运行。此前同类崩溃留下的成片，可在截图插件标准数据目录的 `recordings/<会话 UUID>/recording.mp4` 中取回。

Windows x64 工作区 Release 构建与 Host、截图插件全目标类型检查通过。ZIP 中程序已与本次产物比对，并核对 26 项受管资源和 19 枚嵌入图标。插件 ZIP 的 SHA-256 为 `8706ede7be50482b5a1f46ae35104e8d51f64a65c1fe07722bea63eb26cc32e8`，Host ZIP 为 `d68c5d8ea125b8008f7b1697cdccad1f5c2fb78f7707660392f710ee72943b59`。桌面两条快捷方式的实际目标均已同步，Host 程序 SHA-256 为 `58BE10993C49521BEF4152DCB259F61A255D1D1DA79863CC3C08031EF3F31DB8`。用户实机确认保存、覆盖与取消。[操作步骤及如何查日志](plugins/screenshot/README.md#用户实机验收)

## 截图与录屏 0.4.4

本机请从托盘退出运行中的 LesPortal，再从桌面「LesPortal」启动新版 Host。在「插件库 → 截图 → 选择升级 ZIP」安装 [截图完整版 0.4.4](target/screenshot-releases/capture-0.4.4-win-x64/LesPortal-Screenshot-0.4.4-win-x64.zip)。其他机器可领取[配套 Host](target/screenshot-releases/capture-0.4.4-win-x64/LesPortal-Host-win-x64.zip)。

已信任、启用的插件从命令面板、轮盘或快捷键调用时，默认直接执行。原先保存的「每次确认」和「拒绝」继续生效，可在插件设置中选择「使用默认（直接执行）」。录屏控制条在完成定位和可见绘制后才启动倒计时。单段录制停止后直接封装 MP4，多段按顺序拼接。封装成功会打开预览，失败提示提供原因和已有会话目录。

Windows x64 Release 构建及 Host、截图插件全目标类型检查通过。已核对 ZIP 内程序、清单内 26 项受管资源和 19 枚嵌入图标。插件 ZIP 的 SHA-256 为 `3acc83ff5f89cfc531f66a3f14a993e6570cb54c97c45d4781a1945fd3573d8f`，Host ZIP 为 `d4e28d32073c9a6f850a80e071634c05d6e34e6689770f32ff1990a88322f2b5`。桌面「LesPortal」和「LesPortal 开发模式」的实际目标已同步，Host 程序 SHA-256 均为 `6AE6E8A04A50F763B99013FCE1534653DCFF2E25928A39AA6F3B6D2092B03E6D`。首帧、混合 DPI、停止后预览及快捷入口仍待用户实机确认。[实机验收](plugins/screenshot/README.md#用户实机验收)

## 录屏工具栏 0.4.3

在「插件库 → 截图 → 选择升级 ZIP」选择 [Windows x64 完整版 0.4.3](target/screenshot-releases/recordbar-0.4.3-win-x64/LesPortal-Screenshot-0.4.3-win-x64.zip)。录制中的单行控制条沿用 LesTool 的状态点、等宽计时和两枚矢量按钮。升级包大小为 72.1 MiB，SHA-256 为 `8ecbd72501f771a29c5f06722772f1c305435a5f5adab694fb00f3ccecb7f59e`。

已完成 Windows x64 离线 Release 构建与全目标类型检查。已核对 ZIP 中的程序与本次构建产物一致，19 枚工具栏图标已嵌入，录屏及识别资源与 0.4.2 一致。请在目标设备检查暂停、继续、停止和混合 DPI 下的工具栏位置。[实机验收](plugins/screenshot/README.md#用户实机验收)

## 录屏修复补丁 0.4.2

在「插件库 → 截图 → 选择升级 ZIP」选择 [Windows x64 完整版 0.4.2](target/screenshot-releases/recording-0.4.2-win-x64/LesPortal-Screenshot-0.4.2-win-x64.zip)。本次升级只需更新截图插件，沿用原有 Host。升级包大小为 72.1 MiB，SHA-256 为 `ac389f88379e60c8a36518deade6c057660b9e7334ff5750e1fe0309ee1ff0c1`。

截图插件通过 Windows x64 离线 Release 构建和全目标类型检查。ZIP 中的截图程序与本次编译产物一致。清单所列 26 项受管资源均通过大小和 SHA-256 核对，内容与 0.4.1 相同。首次显示、倒计时和实际录制留待用户在目标设备验收。[录屏操作与实机验收](plugins/screenshot/README.md#用户实机验收)

## 截图工具栏图标补丁

已安装完整版 0.4.0 时，打开「插件库 → 截图 → 选择升级 ZIP」，选择下表的 0.4.1 并确认升级。首次安装从插件库「导入 ZIP」进入。各期使用相同的动作 ID 和原有分期，17 个原版矢量图形嵌入截图程序。

| 插件版本 | 压缩大小 | ZIP SHA-256 |
| --- | ---: | --- |
| [0.1.1](target/screenshot-releases/toolbar-0.4.1-win-x64/LesPortal-Screenshot-0.1.1-win-x64.zip) | 9.7 MiB | `7575418691a02692865833b6534ea9914dbe83f367e438fe7a79575b2d14fa79` |
| [0.2.1](target/screenshot-releases/toolbar-0.4.1-win-x64/LesPortal-Screenshot-0.2.1-win-x64.zip) | 34.8 MiB | `aaaae7554ab592466591edb1287e8dcbbb527ac0c6b6aed100590349384da07b` |
| [0.3.1](target/screenshot-releases/toolbar-0.4.1-win-x64/LesPortal-Screenshot-0.3.1-win-x64.zip) | 34.8 MiB | `1deee902a2a069778916e9d3b1dd4870981c9b15897cdd5e689e87274c86850d` |
| [0.4.1](target/screenshot-releases/toolbar-0.4.1-win-x64/LesPortal-Screenshot-0.4.1-win-x64.zip) | 72.1 MiB | `09b83ed613d32b4cfcaa51bb983a29e5560051b38d61db0b706c8239a5a23091` |

插件通过 Windows x64 离线 Release 构建。已核对包内 17 个 SVG 的嵌入字节、程序与各期资源的 SHA-256，截图 EXE 为 `056c246aae17e51e6b959eee1fa4741c5c5a2d4d237ab980ac2adb0150f1cdb3`。窄屏换行、混合 DPI、悬停提示及工具切换的操作与预期见[用户实机验收](plugins/screenshot/README.md#用户实机验收)。

## 截图插件与配套 Host（2026-11-28）

四份插件 ZIP 可分别离线安装。此表保留 0.4.0 及前三期的原始发行记录。最新工具栏见上方图标补丁。在另一台机器上使用时，将配套空 Host 解压至可写目录后启动，再导入插件。

| 发行包 | ZIP 成员 | 压缩大小 | ZIP SHA-256 |
| --- | ---: | ---: | --- |
| [配套空 Host](target/screenshot-releases/20261128-win-x64/LesPortal-Host-win-x64.zip) | 1 | 11.5 MiB | `c809cce2326760c5e73ea7aa456794e73b600a4bee2420148dca3a2505e8a51d` |
| [截图与标注](target/screenshot-releases/20261128-win-x64/LesPortal-Screenshot-0.1.0-win-x64.zip) | 3 | 9.7 MiB | `5a66f304e3f1a338ac6dcbcc6a6d39c4eef50dc81ccca0f8e68f9eca6d6cada6` |
| [累计加入离线文字和二维码识别](target/screenshot-releases/20261128-win-x64/LesPortal-Screenshot-0.2.0-win-x64.zip) | 22 | 34.8 MiB | `3dc6e6947fae4bd93c73b301cdd2c801eadd584959c95eab6d1822482c140d7d` |
| [累计加入滚动长截图](target/screenshot-releases/20261128-win-x64/LesPortal-Screenshot-0.3.0-win-x64.zip) | 22 | 34.8 MiB | `888454afa1220768f4d6530500b0c8293c15d807d8e213e315d32cb95b2c8470` |
| [完整版，累计加入区域录屏](target/screenshot-releases/20261128-win-x64/LesPortal-Screenshot-0.4.0-win-x64.zip) | 26 | 72.1 MiB | `aafcc10762dddb5bb2718491f80b39fc1aa9a4f245926cb75dc3e97b55ae1deb` |

本次 Windows x64 全工作区已在 MSVC x64 环境以 `cargo build --workspace --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -j 6` 构建。按本页桌面同步步骤更新普通和开发入口，实际目标均对应 Host SHA-256 `67B19844879E87DF671CD7DEA60E1730D5440D2E005CDA56C96AABA35303B08E`。资源备齐后运行以下命令生成四个插件包和单独的空 Host，新一轮请选择新的目录。

```bat
python -X utf8 plugins\screenshot\package.py --with-host --output target\screenshot-releases\next-release
```

SDK 打包时校验了各期清单与动作契约。归档后逐项核对了成员、分期资源、大小、CRC、SHA-256 以及 ZIP 内的程序与 Release 产物。四版共用同一截图程序，程序 SHA-256 为 `c9f2e0e4a2e2896e5e0adb654d8f220f2c9cd4aad29127cb2252492a13a08f87`。本批未运行自动化或手动功能测试。[用户实机验收步骤](plugins/screenshot/README.md#用户实机验收) · [离线资源来源](plugins/screenshot/README.md#构建与资源来源)

## 当前工作区的隔离回归

在 VS x64 命令环境中完成下方工作区 Release 构建后，运行 `python -X utf8 scripts\Verify-M4.py --workspace`。驱动用本次编译的独立示例和仓库清单生成临时 ZIP，在新建便携目录中运行全工作区测试，含需要实际插件进程的用例。每次运行的命令、系统版本、数据库与日志位于 `target/workspace-verification/run-*`。若工作区位于深层目录，可运行 `python -X utf8 scripts\Verify-M4.py --workspace --case-root D:\lp-qa`。驱动将本次独立目录和证据写入所选根目录。真实插件用例在启动前检查最终受管入口的 UTF-16 长度。核对冻结的 M4 发行包仍使用下方原命令。

## 当前 Release · M4 鼠标轮盘（2026-11-22 边缘就近内移）

| 领取文件 | 归档成员 | ZIP SHA-256 |
| --- | --- | --- |
| [空平台 Host](target/m4-packages/LesPortal-releases/20261122T030742Z-4774715bb336429a88f5a52904c1d5ac/LesPortal-M4-win-x64.zip) | `lesportal-host.exe` | `25e1044845f70c2901e71b916689b6505efb6b55f0c6945c7e00aafe6278d04c` |
| [独立回显示例](target/m4-packages/LesPortal-releases/20261122T030742Z-4774715bb336429a88f5a52904c1d5ac/LesPortal-Example-M4-win-x64.zip) | `manifest.json`、`lesportal-example.exe` | `189a2d6da936b71d29a89cfef4ea5c22b78dca7f5762c7ae3f2094fa0d267e72` |

本代绝对目录为 `D:\Program\code\LesPortal\target\m4-packages\LesPortal-releases\20261122T030742Z-4774715bb336429a88f5a52904c1d5ac`，目录中的两个 ZIP 如上表。再次打包时按指针中的 `directory` 找到当次发行代。本次逐项验证归档 CRC、精确成员名、归档内 EXE 与 Release EXE 的字节，以及清单与源码的字节。[M4 指针](target/m4-packages/LesPortal-M4-latest.json) · [包及成员指纹](target/m4-verification/run-naserjup/archives.json)

完全退出其他 Host，将平台包解压到新的可写目录。启动后从「桌面设置与快捷键」打开独立编辑器或导入示例 ZIP，按顺序保存甲乙、配置来源后执行。验证 v6 升级时复制整个已退出的 M3 便携目录，只替换副本中的 Host。副本首次打开在事务中升级至 v7；继续运行 M3 时使用原 v6 目录。[Win10 顺序验收清单](07_质量测试与验收/21_M4_鼠标轮盘_Win10统一验收.md)

### M4 构建、打包及无界面复验

在 `D:\Program\code\LesPortal` 的 `cmd.exe` 中执行下列命令。Windows 10 x64 build 19045.2006，Rust/Cargo 1.98.1，MSVC 14.44.35207、Windows SDK 10.0.26100.0、GPUI Kit 0.10.0。Cargo.lock 的 SHA-256 为 `d7146f05faccbdfd679c7cf2ee6e408545efe96185f716da80076d405efb3864`。本轮只扩展了既有 windows-sys 的 Win32 feature。新增第三方依赖数为零。[工具链记录](target/m4-build/toolchain.log) · [构建输入指纹](target/m4-build/edge-inset/source-inputs.json)

```bat
call D:\Program\VS\VC\Auxiliary\Build\vcvars64.bat
cargo +1.98.1-x86_64-pc-windows-msvc build --workspace --locked --release --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -j 6
C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Portable.ps1 -Milestone M4 -OutputDirectory target\m4-packages
C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Update-Desktop.ps1 -BuildDirectory target\m4-build\cargo\x86_64-pc-windows-msvc\release
python -X utf8 scripts\Verify-M4.py
```

最终工作区 Release 构建退出 0，分包退出 0。本次对 `crates/host/src/desktop/wheel/geometry.rs` 运行 `rustfmt +stable --edition 2024 --check`，退出 0。桌面同步退出 0，普通与开发两个快捷方式均已回读核对，目标 Host 的 SHA-256 均为 `aea66dfbea22dce28583c7d808abb645fc768d335721d549d1d60ceac8023d4f`。独立示例由 SDK 的生产打包命令校验清单与公开动作契约。两份旧发行指针及所指的 18 份归档与开发前的 SHA-256 全部相符。[编译](target/m4-build/edge-inset/release.log) · [打包](target/m4-build/edge-inset/package.log) · [桌面同步日志](target/m4-build/edge-inset/desktop.log) · [旧发行指纹](target/m4-build/previous-releases.json)

复验驱动在 `target\m4-verification\run-*` 创建每次独立的工作目录、SQLite、插件数据和 TMP/TEMP。使用 M4 构建缓存编译测试二进制，只运行 `m4_` 过滤出的无界面用例。真实子进程只接受不会开窗的示例动作。桌面钩子、系统快捷键注册、选区读取、指针和 UI 观察由用户现场执行。[复验驱动](scripts/Verify-M4.py) · [逐 ID 覆盖与后台实录](07_质量测试与验收/22_M4_需求覆盖与后台验证.md)

## 已交付 Release · M3 命令面板

| 领取文件 | 用途 |
| --- | --- |
| [LesPortal-M3-win-x64.zip](target/m3-packages/LesPortal-releases/20261121T021447Z-03db8944a14146d59071afc09a10e852/LesPortal-M3-win-x64.zip) | 空平台。解压到新的本地可写目录，仅该包中包含的 Host 即可启动 |
| [LesPortal-Example-M3-win-x64.zip](target/m3-packages/LesPortal-releases/20261121T021447Z-03db8944a14146d59071afc09a10e852/LesPortal-Example-M3-win-x64.zip) | 在插件库导入此 ZIP，核对来源后启用。用于三份命名配置、原选区、文件反馈及独立窗口 |
| [LesPortal-Action-M3-win-x64.zip](target/m3-packages/LesPortal-releases/20261121T021447Z-03db8944a14146d59071afc09a10e852/LesPortal-Action-M3-win-x64.zip) | 第二个插件，用于同时注册、稳定选择、通知隔离和高风险确认 |
| [LesPortal-SDK-M3-win-x64.zip](target/m3-packages/LesPortal-releases/20261121T021447Z-03db8944a14146d59071afc09a10e852/LesPortal-SDK-M3-win-x64.zip) | 包含生成器、窗口／动作／后台服务模板、插件分包脚本和开发指南 |
| [完整发行目录](target/m3-packages/LesPortal-releases/20261121T021447Z-03db8944a14146d59071afc09a10e852) | 包含升级示例、后台示例、运行时 A／B／C 等其余独立 ZIP，合计九包 |

平台 ZIP 的 SHA-256 为 `a160be6e093b89a78a179a7090bbf6f41ff63f225d3de4cd3eca1b588337e1e1`。再次分包后以 [M3 发行指针](target/m3-packages/LesPortal-M3-latest.json) 的 `directory` 为准。[九份归档的成员、CRC 校验与 SHA-256](target/m3-verification/contents.log)

### 本轮实际执行

在 `D:\Program\code\LesPortal` 的 `cmd.exe` 中使用已安装 VS 2022 x64 工具、Rust 1.98.1 和本地 Cargo 缓存。完整工作区的离线 Release 和 PowerShell 分包均返回 0。[最终编译日志](target/m3-build/release.log) · [分包日志](target/m3-build/package.log)

```bat
call D:\Program\VS\VC\Auxiliary\Build\vcvars64.bat
cargo +1.98.1-x86_64-pc-windows-msvc build --workspace --locked --release --offline --target x86_64-pc-windows-msvc --target-dir target\m3-build\cargo -j 6
C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Portable.ps1 -Milestone M3 -IncludeUpgradeExample -IncludeSdk -IncludeRuntimeExamples -OutputDirectory target\m3-packages
python target\m3-verification\verify.py
```

开发时曾用 `cargo +1.98.1-x86_64-pc-windows-msvc build -p lesportal-ui --release --offline --target x86_64-pc-windows-msvc --target-dir target\m3-build\cargo -j 6` 预编译共享组件。锁定工具链未安装 rustfmt 组件，新增模块及相关 UI 文件的格式检查使用本机 `rustfmt +stable`。[格式检查命令及文件范围](target/m3-build/fmt-check.cmd)

后台驱动逐一比对归档内容与 Release EXE、源码清单。它在独立目录复制源码、加入无界面验收入口，使用同一版本 Cargo 运行 Host 用例，并经正式示例验证真实 IPC。独立 SDK 模板的构建另有记录。[后台实测与逐 ID 证据](07_质量测试与验收/20_M3_Win10后台验证.md) · [Win10 统一验收清单](07_质量测试与验收/19_M3_命令面板统一验收.md)

### 升级已有便携目录

验证迁移时先完全退出旧 Host，将整个便携目录复制到验收位置，再在副本中替换 Host。M3 首次打开会事务迁移至 SQLite v6。继续运行 M2 时使用原 v5 目录。M3 的构建、发行和验证目录分别为 `target\m3-build`、`target\m3-packages` 和 `target\m3-verification`。[M2 完整发行指针](target/m2-complete-packages/LesPortal-M2-latest.json)

### 构建依赖

新增本项目工作区成员 `lesportal-ui`，Host 和独立示例共同使用已锁定的 GPUI Kit 0.10.0 与简中资源。Host 对微软官方 `windows 0.62.2` 加入直接依赖，读取 UI Automation 文本选区。`windows-sys 0.61.2` 沿用工作区版本。此批没有引入新的第三方软件包。

## 环境要求的已知边界

- 产品必须支持 Windows 10/11 x64，核心场景在离线条件下可用。
- 技术路线为 Rust + GPUI；具体 Rust、GPUI、MSVC、Windows SDK 版本及 GPU 最低要求需通过后续 Gate0 确认并锁定。
- 不得把上游产品的完整开发依赖表直接当成本项目安装清单。
- M0 构建环境及产物记录如下。最低运行环境须由后续双平台实测确定。

## 历史 Release · M2 完整开发交付

在 VS 2022 x64 环境使用锁文件和已有 Cargo 缓存离线编译整个工作区。正式分包时 SDK 校验每个插件的清单、公开动作契约、入口路径和 x64 PE。开发与分包阶段未启动 Host、运行插件或执行验收用例。[编译日志](target/m2-verification/complete-host/final-build.log) · [分包日志](target/m2-verification/complete-host/final-package.log) · [文件名、成员和 SHA-256](target/m2-build/verified-contents.log)

本轮后台验收涵盖实际插件进程、SDK 模拟、SQLite 迁移、文件交付和内存控件树。此次修正包括 SDK 模拟的管道名和卸载期间受管 EXE 的短暂共享冲突。平台 ZIP 的 SHA-256 为 `af81f463984dec72d99d35e07fbfcdf44786202069c9ef46696b08f5f91936ea`。[Win10 后台验证及现场步骤](07_质量测试与验收/18_M2_完整版本_Win10后台验证记录.md)

```bat
call D:\Program\VS\VC\Auxiliary\Build\vcvars64.bat
cargo +1.98.1-x86_64-pc-windows-msvc build --workspace --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m2-build\cargo -j 3
C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Portable.ps1 -Milestone M2 -IncludeUpgradeExample -IncludeSdk -IncludeRuntimeExamples -OutputDirectory target\m2-complete-packages
```

| 领取的压缩包 | 用途 |
| --- | --- |
| [LesPortal-M2-win-x64.zip](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73/LesPortal-M2-win-x64.zip) | 平台，仅含 Host；解压到新的本地可写目录 |
| [基础示例](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73/LesPortal-Example-M2-win-x64.zip) 和 [升级示例](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73/LesPortal-Example-Upgrade-M2-win-x64.zip) | 独立窗口、卸载保留与 v0.1.0 → v0.2.0 升级和回退 |
| [动作示例](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73/LesPortal-Action-M2-win-x64.zip) 和 [后台示例](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73/LesPortal-Background-M2-win-x64.zip) | 声明式设置、敏感读取、高风险动作、能力依赖与后台服务 |
| [运行时 A](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73/LesPortal-Runtime-A-M2-win-x64.zip)、[B](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73/LesPortal-Runtime-B-M2-win-x64.zip)、[C](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73/LesPortal-Runtime-C-M2-win-x64.zip) | 三个独立插件，用于父子调用、故障定位、协作取消、并发和恢复 |
| [开发者 SDK](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73/LesPortal-SDK-M2-win-x64.zip) | 内置三种模板的 CLI、打包脚本和离线开发手册 |

首次分包直接写入上述目录。后续再次发布到同一目录时，先读取 [LesPortal-M2-latest.json](target/m2-complete-packages/LesPortal-M2-latest.json) 的 `directory` 定位新一代，之前的包可继续使用。[SDK 手册](sdk/README.md)

### 本次新增的直接依赖

三项均沿用已有锁文件版本。维护情况取自 2026-11-20 的上游仓库记录，日期为最近推送。[来源快照](target/m2-build/dependency-sources.log)

| 名称和版本 | 用途与选择原因 | 上游状态 |
| --- | --- | --- |
| `flate2 1.1.11` | 解压本地 ZIP 的 Deflate 条目，复用锁文件中的实现，配合 Host 限制解压产物的大小 | 仓库未归档，2026-11-18 有推送。[flate2-rs](https://github.com/rust-lang/flate2-rs) |
| `crc32fast 1.5.5` | 核对 ZIP 条目声明的 CRC-32，沿用现有校验算法实现 | 仓库未归档，2026-11-14 有推送。[rust-crc32fast](https://github.com/srijs/rust-crc32fast) |
| `raw-window-handle 0.6.2` | 从 GPUI 的窗口句柄接口取得对应的 HWND，供托盘和全局快捷键使用 | 仓库未归档，2026-04-05 有推送。[raw-window-handle](https://github.com/rust-windowing/raw-window-handle) |

## 历史 Release · M2 第四批安全升级与失败回退

2026-11-20，在 `D:\Program\code\LesPortal` 使用 `cmd.exe`、Rust 1.98.1、MSVC x64 和已有依赖缓存离线构建。预览修复后的 Release 编译和分包均返回 0。平台包仅包含 Host，两个示例包各包含示例 EXE 和清单。三个 ZIP 的成员、CRC 和文件内容均已核对。[最终编译与分包日志](target/m2-verification/batch4-intake/rebuild.log) · [最终归档与 Release 输出逐项核对](target/m2-verification/batch4-intake/release-final.log)

```bat
call D:\Program\VS\VC\Auxiliary\Build\vcvars64.bat
cargo +1.98.1-x86_64-pc-windows-msvc build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m2-build\cargo -j 2 -p lesportal-host -p lesportal-example
C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Portable.ps1 -Milestone M2 -OutputDirectory target\m2-batch4-packages -IncludeUpgradeExample
```

| 便携包 | SHA-256 |
| --- | --- |
| [平台](target/m2-batch4-packages/LesPortal-M2-win-x64.zip) | `f460095fcd42447688861fc35197224006cacba1603a073c7d9852f4d212f8c4` |
| [基线示例 v0.1.0](target/m2-batch4-packages/LesPortal-Example-M2-win-x64.zip) | `29c881ac21e130a678f0311f92f6449054bcec2e633df9c184a3186fae6de8cb` |
| [升级示例 v0.2.0](target/m2-batch4-packages/LesPortal-Example-Upgrade-M2-win-x64.zip) | `faed5d0509fdc27c05d1fe73556b53c4f323e28faf4affd9e482ca41457aa168` |

验收时将三个包分开解压，先安装基线，再从已安装插件选择升级包。两个包的 ID 均为 `org.lesportal.example`。基线数据版本为 0，候选声明支持从 0 迁到 1。用新目录或已关闭的便携目录副本验证，第四批会将平台数据库升级到 schema v4。[步骤、失败注入及预期结果](07_质量测试与验收/15_M2_安全升级与回退_Win10.md)

## M2 第三批 Release · 显式强停卸载

2026-11-20，Agent 在 `D:\Program\code\LesPortal` 使用 `cmd.exe`、Rust 1.98.1、MSVC x64 和本机依赖缓存完成离线 Release 构建。构建与分包均返回 0，已核对两份归档的内容。[编译日志](target/m2-build/batch3-release.log) · [打包与 SHA-256](target/m2-build/batch3-package.log)

```bat
call D:\Program\VS\VC\Auxiliary\Build\vcvars64.bat
cargo +1.98.1-x86_64-pc-windows-msvc build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m2-build\cargo -j 10 -p lesportal-host -p lesportal-example
C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Portable.ps1 -Milestone M2 -OutputDirectory target\m2-batch3-packages
```

| 文件与归档内容 | SHA-256 |
| --- | --- |
| [第三批平台包](target/m2-batch3-packages/LesPortal-M2-win-x64.zip) · `lesportal-host.exe` | `a05194ff9aa2e1c4e1dabcb4b43700c40c8e52ab53d8d9712af3cea932b16809` |
| [第三批独立示例包](target/m2-batch3-packages/LesPortal-Example-M2-win-x64.zip) · `lesportal-example.exe`、`manifest.json` | `76c18f359817a2e3f556a138c362bd5afb6fe65eaf64e416c99a713a36fa19ca` |

将平台和示例分别解压到新目录。若要验证迁移，先关闭旧版 Host，复制整个便携目录，再在副本中使用第三批 Host。它会将平台库升级到 SQLite schema v3，旧版 Host 需要使用原目录。[Win10 操作步骤与预期结果](07_质量测试与验收/13_M2_强停卸载_Win10.md)

## M2 第二批 Release · 在途停用

2026-11-20，Agent 在 `D:\Program\code\LesPortal` 的 `cmd.exe` 中用锁定的 Rust 1.98.1、MSVC x64 和现有依赖缓存离线构建。Release 编译与打包均返回 0，已核对两个 ZIP 的成员。第二批输出写入单独的目录。[编译日志](target/m2-build/batch2-release.log) · [打包与指纹](target/m2-build/batch2-package.log)

```bat
call D:\Program\VS\VC\Auxiliary\Build\vcvars64.bat
cargo +1.98.1-x86_64-pc-windows-msvc build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m2-build\cargo -j 10 -p lesportal-host -p lesportal-example
C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Portable.ps1 -Milestone M2 -OutputDirectory target\m2-batch2-packages
```

| 文件与归档内容 | SHA-256 |
| --- | --- |
| [第二批平台包](target/m2-batch2-packages/LesPortal-M2-win-x64.zip) · `lesportal-host.exe` | `f4671323f4aea1de426e11009e51096bec6d6185b254faade9308cb40bf644b4` |
| [第二批独立示例包](target/m2-batch2-packages/LesPortal-Example-M2-win-x64.zip) · `lesportal-example.exe`、`manifest.json` | `76c18f359817a2e3f556a138c362bd5afb6fe65eaf64e416c99a713a36fa19ca` |

分别解压平台与示例，使用第二批平台包中的 Host 验收在途停用。[操作步骤与预期结果](07_质量测试与验收/11_M2_在途停用_Win10.md)

## M2 第一批 Release · 卸载与重装

2026-11-20，Agent 在 `D:\Program\code\LesPortal` 的 `cmd.exe` 中使用现有工具链、锁文件和缓存离线构建。M2 输出写入独立目标目录，原 M1 桌面快捷方式仍指向 M1。以下构建和打包命令均返回 0。[最终编译日志](target/m2-build/release.log) · [打包日志](target/m2-build/package.log)

```bat
call D:\Program\VS\VC\Auxiliary\Build\vcvars64.bat
cargo +1.98.1-x86_64-pc-windows-msvc build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m2-build\cargo -j 10 -p lesportal-host -p lesportal-example
C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Portable.ps1 -Milestone M2
```

| 本批文件与归档内容 | SHA-256 |
| --- | --- |
| [M2 平台包](target/m2-packages/LesPortal-M2-win-x64.zip) · `lesportal-host.exe` | `fe92c2018e81e01a89c8fdd3e3732d3e37a2fea32c30483b5b08ec6a5bcff0db` |
| [M2 独立示例包](target/m2-packages/LesPortal-Example-M2-win-x64.zip) · `lesportal-example.exe`、`manifest.json` | `76c18f359817a2e3f556a138c362bd5afb6fe65eaf64e416c99a713a36fa19ca` |

使用 M2 请将两包分别解压，再运行平台包中的 Host。迁移验证使用已关停的 M1 便携目录副本。首次打开时 M2 会把平台数据库迁移到版本 2，原 M1 Host 仅读取版本 1 或新建数据库。[迁移与卸载验证](07_质量测试与验收/09_M2_卸载与重装_Win10.md)

## M1 Release · 首次调用（历史记录）

2026-11-20，Agent 在 `D:\Program\code\LesPortal` 使用 Rust 1.98.1 x64 MSVC、VS 2022 v143、Windows SDK 10.0.26100.0 和 GPUI Kit 0.10.0 编译。下列命令在 `cmd.exe` 中返回 0。依赖第一次解析需要已缓存的包或网络；最后一次 Release 使用锁文件和本机缓存离线完成。最终增量编译耗时 5.48 秒。[依赖解析](target/m1-build/fetch.log) · [最终编译](target/m1-build/release.log) · [打包输出](target/m1-build/package.log)

```bat
cargo +1.98.1-x86_64-pc-windows-msvc fetch --target x86_64-pc-windows-msvc
call D:\Program\VS\VC\Auxiliary\Build\vcvars64.bat
cargo +1.98.1-x86_64-pc-windows-msvc build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target -j 10 -p lesportal-host -p lesportal-example
C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-M1.ps1
```

| 本批文件 | SHA-256 |
| --- | --- |
| [平台包](target/m1-packages/LesPortal-M1-win-x64.zip)，仅 `lesportal-host.exe` | `05ab5403201e3a75f21f27fbb11d8818064d8794abaf47f358dfc50451ffad61` |
| [独立示例包](target/m1-packages/LesPortal-Example-M1-win-x64.zip)，含 `manifest.json` 与 `lesportal-example.exe` | `8db56936930a8063d8a098b0ccc9a09b678e9da9df54828d9cba3faaa96a28e5` |
| [Host 可执行文件](target/x86_64-pc-windows-msvc/release/lesportal-host.exe) | `d9a6ed3f16dfc1a24a02960724fd596af6fbcb0e467e52df623466593752eadc` |
| [示例可执行文件](target/x86_64-pc-windows-msvc/release/lesportal-example.exe) | `986694b8d3b1edc528c8432d065df2d9b067e4aec0f2e35985ba1f2407e64553` |
| [示例清单](examples/process-plugin/package/manifest.json) | `085f9446d0d9033214eb536a7db54355e9f98b94edb0425c88836d764ad16d79` |
| [工作区锁文件](Cargo.lock) | `626f488414651e2c921a4f9751dfdf2bccda7a03b966664d3020d440234009d0` |

已核对 ZIP 条目。桌面“LesPortal”快捷方式指向原 Release 路径，现在启动 M1；“LesPortal 开发模式”继续进入 M0 进程探针。普通 Host 的 SQLite 和受管插件位于 **Host EXE 所在目录**的 `data\platform\platform.sqlite` 与 `plugins\<内容 SHA-256>\`。独立解压得到的便携目录有自己的数据。[本批依赖、许可与维护状态](06_数据隐私与安全/04_M1构建依赖.md)

## M0 Release · GPUI Kit 0.10.0（历史记录）

2026-11-19 由 Agent 在 `D:\Program\code\LesPortal` 执行。构建机为 Windows 10 x64（19045.2006），使用 Rust 1.98.1（`48a229cea`）、Cargo 1.98.1（`797e8a9bc`）、VS 2022 17.14.2、MSVC 14.44.35207 和 SDK 10.0.26100.0。Kit 的默认组件和资产已启用，GPUI 运行时锁定为 `gpui-pre 0.3.12`。桌面快捷方式直接指向本批 Release 目录。

在工程目录使用 `cmd.exe`，依赖解析与构建均返回 `0`。Release 构建耗时 2 分 27 秒。[解析与下载日志](target/m0-build/kit-fetch.log) · [构建日志](target/m0-build/kit-release.log)

```bat
cargo +1.98.1-x86_64-pc-windows-msvc fetch --target x86_64-pc-windows-msvc
call D:\Program\VS\VC\Auxiliary\Build\vcvars64.bat
cargo +1.98.1-x86_64-pc-windows-msvc build --release --locked --target x86_64-pc-windows-msvc --target-dir target -j 10 -p lesportal-host -p lesportal-example
```

| M0 当时构建的文件（原输出位置已用于新批次） | 历史 SHA-256 |
| --- | --- |
| Host | `ffb91a8cbf358f3e5f713c7e39e794fa411af6b858adaf859ce7a0774d4117b8` |
| 示例插件 | `edfd194b318230694fbafd8b972aeea51b0e564881739f5cdde107ee39150e7b` |
| Cargo.lock | `9262cb651b1e4452ebb2b9e67518efe74c2c259020adc8f57cc7c9ef63be660a` |

## M0 首次 Release 构建（历史记录）

2026-11-19 由 Agent 在 `D:\Program\code\LesPortal` 执行。构建机为 Windows 10 x64，build 19045.2006。Rust 为 1.90.0（`1159e78c4`），Cargo 为 1.90.0（`840b83a10`），GPUI 为 0.2.2。原生工具为 VS Community 2022 17.14.2、MSVC 14.44.35207、Windows SDK 10.0.26100.0（x64 `fxc.exe`）。

首次解析执行了以下命令，退出码为 `0`。此批次的锁文件散列保留在下表。[解析日志](target/m0-build/resolve.log)

```bat
cargo +1.90.0-x86_64-pc-windows-msvc generate-lockfile
```

以下命令在同一 `cmd.exe` 会话中初始化本机 x64 工具环境并构建两个程序。Cargo 退出码为 `0`，耗时 2 分 37 秒。[构建日志](target/m0-build/release.log)

```bat
call D:\Program\VS\VC\Auxiliary\Build\vcvars64.bat
cargo +1.90.0-x86_64-pc-windows-msvc build --release --locked --target x86_64-pc-windows-msvc --target-dir target -j 10 -p lesportal-host -p lesportal-example
```

| 历史文件 | SHA-256 |
| --- | --- |
| Host | `f7d8bc89c0ec46b4ffa21586f0e36e2b0fe52f1be8d881a31dc3ce064eb81853` |
| 示例插件 | `c8284d822e754a1093a01c44dc2a60c0579811aff10461d87081c70ec9ec527e` |
| Cargo.lock | `b87438983b093ed5fa5bac41ce7cb6bc06a58f1b18a8f9d73d90be638b8cb1d0` |

## 常用命令

| 目的 | 当前状态 | 何时登记 |
| --- | --- | --- |
| 依赖解析 | 已锁定本次构建的依赖，见上文 | 重新选版时保存新锁文件与解析记录 |
| 本地启动 | M2 发行包在 Win10 x64 创建主窗口并初始化便携数据库 | 其他环境取得实测证据后补充 |
| 编译 | M2 第四批 Release 成功，见上文 | 更换输入或工具链时登记新的构建结果 |
| 自动化与手动测试 | M2 三批的 Win10 实测范围与证据见本页顶部 | 继续按用例登记执行环境、结果与证据 |
| 便携版打包 | M2 第四批已生成平台包、基线示例包和升级示例包 | 正式发行仍需 M5 核对 |

不得把示例、预想命令或第三方项目命令填入“已验证命令”。未来登记应同时记录工作目录、前置条件、精确命令、执行人、环境、日期、退出结果及证据位置。

## 用户执行验证的工作方式

1. 开发里程碑交付时，Agent 提供变更范围、关联需求、前置条件、操作步骤和预期结果。
2. 用户在相应 Windows 环境执行，记录失败和成功的实际证据。
3. Agent 根据用户提供的日志和截图分析问题；不代替用户运行或重跑。
4. 单个平台成功不能替代另一个平台的证明；文档生成不能替代编译、运行或验收。
5. 完成验收后再把实际可执行命令和证据索引登记至本文件。

## 发布

尚未配置发布。MVP 发行目标为离线可运行的便携包；安装版属于后续版本。发布时必须满足许可证审查、依赖来源记录、工具链与依赖锁定、升级回退以及 Win10/11 x64 双平台验收。


默认发布包为平台本体。验收附件中另行提供示例插件，先核对空状态，再从本地导入。用户后续按[Gate0](07_质量测试与验收/04_Rust_GPUI_Gate0实施验收清单.md)及[场景清单](07_质量测试与验收/05_V2.7_MVP场景验收.md)执行。
