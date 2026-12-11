# LesPortal

面向 Windows 10/11 x64 的插件驱动桌面效率平台。用户可以通过键盘命令面板和 24 位鼠标轮盘调用同一注册动作。首版以离线便携包交付 Host，默认不附带业务工具。开发者用 Rust 编写插件，自定义窗口使用 GPUI。

在插件库中导入本地 ZIP，核对来源与权限后启用，即可为动作配置入口、查看任务与诊断。卸载默认保留数据。重装同一稳定 ID 的插件后，可以恢复兼容配置并重新授权。

## 从源码构建 Host

在 Windows x64 上准备 rustup、Visual Studio 2022 的 MSVC v143 x64 C++ 工具集，以及包含 `fxc.exe` 的 Windows SDK。在已加载 x64 MSVC 环境的 PowerShell 中进入仓库根目录，执行以下命令。[Rust 工具链](rust-toolchain.toml) · [工作区依赖锁文件](Cargo.lock)

```powershell
rustup toolchain install 1.98.1-x86_64-pc-windows-msvc --profile minimal
cargo +1.98.1-x86_64-pc-windows-msvc build --release --locked --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-host -p lesportal-sdk
.\target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-host.exe
```

首次构建需要下载依赖。工具链和 Cargo 依赖都已在本机缓存时，可给 `cargo build` 加上 `--offline`。

## Release 便携包与预装清单

在 [预装清单](scripts/portable-plugins.json) 中选择随包发布的插件。路径相对于清单所在的目录。`enabled` 决定解压后该插件是否已启用。例如，预装并启用「浏览器操作」可写成

```json
{
  "plugins": [
    { "manifest": "../plugins/browser/package/manifest.json", "enabled": true }
  ]
}
```

已有完整插件 ZIP 时，可将 `manifest` 替换为 `package` 并填写 ZIP 的相对路径。两种来源都经过 Host 插件包校验和安装登记。下方命令会将项目的 `LICENSE` 放入便携 ZIP 根目录。空清单 `{"plugins":[]}` 生成空白平台，解压后只有 `lesportal-host.exe` 和 `LICENSE`。清单仅设置包的启用状态，后台服务仍由用户单独授权，系统通知默认关闭。

在已加载 x64 MSVC 环境的仓库根目录执行下列命令。构建沿用项目固定的工具链并读取离线依赖缓存，打包脚本还使用 Python 3。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\Package-Portable.ps1 -Milestone M4 -Build
```

脚本打印本次发行目录和 SHA-256。取该目录中的 `LesPortal-M4-win-x64.zip`，解压到新的可写目录。从托盘完全退出此前运行的 Host，再打开解压得到的 `lesportal-host.exe`。有预装插件时，打包脚本会为选中的插件生成全新的安装数据库，并将受管插件及初始化所需内容加入 ZIP。

## Debug 便携版与插件热升级

从托盘完全退出当前 LesPortal，再从同一 MSVC 环境执行

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\Start-DebugPortable.ps1
```

首次运行会准备并打开完整的插件管理平台。以后也可以双击 `target\debug-portable\lesportal-debug.exe`。保留这个文件名，Host 据此选择 Debug 模式。更改 Host 源码后，退出 Host 并给启动脚本加 `-Build` 即可更新。Debug 将安装、授权和设置存入同目录的 `profile\`，启动和运行期间只扫描旁边的 `plugin-updates\`。切换 Release 与 Debug 时均需先从托盘退出，以释放全局快捷键和轮盘。单 EXE 调试继续使用 `lesportal-host.exe --dev-plugin <示例.exe>`。

在 Debug 中首次导入并信任要开发的插件。没有初始 ZIP 时，下面的命令也可以生成第一个包供手动导入。以后每次修改插件后，在仓库根目录执行同一条命令（Python 3.11 或更高版本）

```powershell
python scripts/package-dev-plugin.py plugins/browser
```

将 `plugins/browser` 换成正在开发的插件目录。工具同时更新开发包清单与插件握手版本，数值补丁号递增后加上 `+dev`，正式清单保持原版本。生成完毕的 ZIP 会直接出现在 Debug 的更新目录。若移动了便携目录，可加 `--portable <新的Debug目录>`。[截图插件打包所需资源](plugins/screenshot/README.md#构建与资源来源)

已启用插件的普通高版本包自动进入现有升级流程。队列等待文件写入完成、在途动作排空和候选健康检查。新增权限、发布者变化或缺少运行授权时，在插件详情核对后继续。相同 ZIP 的处理记录按 SHA-256 跨重启保留。损坏包保留在投放目录，失败步骤可在 `profile\data\platform\debug-plugin-updates.log` 查看。已开始升级的失败还可在插件详情查看恢复状态。

## 打包插件

以下以剪贴板历史为例，使用上一步生成的 SDK 将插件打成可导入的 ZIP。在仓库根目录执行，输出文件名须尚未被占用。

```powershell
$pluginName = 'clipboard'
$releaseDir = '.\target\m4-build\cargo\x86_64-pc-windows-msvc\release'
cargo +1.98.1-x86_64-pc-windows-msvc build --release --locked --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p "lesportal-$pluginName"
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\Package-Plugin.ps1 -Manifest ".\plugins\$pluginName\package\manifest.json" -Executable "$releaseDir\lesportal-$pluginName.exe" -OutputZip ".\target\packages\$pluginName.zip" -Sdk "$releaseDir\lesportal-sdk.exe"
```

将 `$pluginName` 改为 `ai-provider`、`browser`、`script-actions`、`translation` 或 `volume` 可打包相应插件。截图插件按功能阶段打包，OCR 和录屏还需额外资源。[截图插件构建与资源来源](plugins/screenshot/README.md#构建与资源来源)

## 开发文档

- 开发自己的插件、生成模板与示例包，见 [SDK 指南](sdk/README.md)。
- 查阅清单字段、能力授权与版本要求，见 [插件契约](05_平台能力与插件/01_插件契约与清单规范.md) 和 [信任模型](06_数据隐私与安全/02_信任模型与执行风险.md)。
- 了解 Host 与插件进程如何协作，见 [产品架构](02_产品架构/00_产品架构总纲.md) 和 [IPC 消息与错误契约](11_工程契约/02_IPC消息与错误契约.md)。

## 许可证

LesPortal 自有代码采用 MIT 许可证，署名为 `2026 LesPortal contributors`。随附的第三方组件、模型、图标及已有独立署名的代码各自保留原许可证和版权声明。[项目许可证](LICENSE) · [第三方依赖与发行范围](06_数据隐私与安全/03_开源许可证与第三方依赖合规.md)
