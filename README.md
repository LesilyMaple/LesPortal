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
