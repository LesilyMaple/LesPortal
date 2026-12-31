# 第一个 LesPortal 插件

目标是在没有 LesPortal 主仓库的 Windows x64 电脑上做一个只读回显插件。整个流程从解压后的 SDK 根目录开始，插件工程单独保存。生成的 ZIP 可交给装有兼容 Host 的用户导入。

## 交给 AI 做

把解压目录和下面这段话一起交给能读取文件的编程工具。把插件 ID、保存位置和业务需求换成自己的。

> 请先阅读开发包里的 `skills/lesportal-plugin-dev/SKILL.md`，用同目录下对应的参考资料。请用 `minimal` 模板在我的项目目录创建 `org.example.uppercase`，把命令面板输入的英文转成大写。不要读取剪贴板或访问网络。请生成可导入的 Release ZIP，列出权限、文件位置、校验值和验收步骤。

已经在工具中加载 Skill 时，可以直接用 `$lesportal-plugin-dev` 加需求，并提供 SDK 根目录。复制 Skill 后仍要保留原开发包。只修改已有项目时，把工程目录也交给 AI，无须再生成一次。

## 准备环境

- **只需校验或打包**　开发包可离线创建工程和检查清单。打包现有编译产物还需保留对应的工程源码、锁文件和[编译回执](packaging.md#核对编译回执)。
- **要编译自己的插件**　需要 rustup、Rust 1.100.1 x64 MSVC 工具链、Visual Studio 2022 Build Tools 的 MSVC v143 x64 C++ 工具集及 Windows SDK。窗口模板使用 GPUI Kit 1.0.0 和 GPUI Fast 0.1.24，构建 Windows 图形后端还需要 `fxc.exe`。首次构建需要可取得 Cargo 依赖。开发包未捆绑编译器、依赖镜像或 Host。
- **使用正确的终端**　从 VS 的 x64 Native Tools 命令提示符启动 `powershell -NoProfile`，进入解压目录。以下各段请在同一个 PowerShell 会话中顺序执行。示例目录在当前用户的文档目录下，可换成任意可写的项目目录。不要放在其他 Cargo 工作区、Host 的安装目录或更新目录里。

先从可信发布页取得 SDK 的 SHA-256，用 `Get-FileHash -Algorithm SHA256 -LiteralPath <下载的ZIP路径>` 比对。确认来源后再运行解压出的程序。

```powershell
$sdkRoot = (Get-Location).Path
$sdk = (Get-Item -LiteralPath (Join-Path $sdkRoot 'lesportal-sdk.exe') -ErrorAction Stop).FullName
$pack = (Get-Item -LiteralPath (Join-Path $sdkRoot 'Package-Plugin.ps1') -ErrorAction Stop).FullName
& $sdk --version
if ($LASTEXITCODE -ne 0) { throw '请使用配套的新版 SDK' }
Get-Command rustup, cargo, cl.exe, link.exe -ErrorAction Stop
rustup toolchain list
```

输出的第一项版本属于 SDK，括号中的 `HOST_API` 是它所针对的 Host API。与包内 `VERSION.txt` 核对。当前模板按 Host API `[0.1.0, 0.2.0)`、清单 1.0 和通信协议 1.0 声明兼容范围。实际还要看宿主支持的特性和字段。安装程序版本、插件自身版本和 Host API 各自管理。

工具链缺失时先准备好 rustup，再在联网环境执行 `rustup toolchain install 1.100.1-x86_64-pc-windows-msvc --profile minimal`。找不到 `cl.exe` 或 `link.exe` 时检查 VS 工作负载和终端，窗口工程再用 `Get-Command fxc.exe` 确认 Windows SDK 已加载。

## 生成最小工程

```powershell
$parent = [Environment]::GetFolderPath('MyDocuments')
$project = Join-Path $parent 'LesPortal-First-Echo'
& $sdk new minimal org.example.first-echo $project
if ($LASTEXITCODE -ne 0) { throw '项目生成失败，请检查 ID 和新目录名' }
Set-Location -LiteralPath $project
$manifest = Join-Path $project 'plugin\package\manifest.json'
```

目标目录必须尚不存在，父目录必须存在。重做时换一个目录，继续编辑已有工程时直接进入工程。不要删除已有工程来重试。

| 要改什么 | 位置 |
| --- | --- |
| 插件身份、动作、权限、参数、中文标题 | `plugin/package/manifest.json` |
| 回显函数、业务处理、编译时嵌入的清单 | `plugin/src/main.rs` |
| 合成输入 | `fixtures/selection.json`、`missing-ocr.json`、`empty.json` |
| 协议和运行库 | `crates/protocol` 和 `sdk/runtime`。窗口模板改用 `crates/ui` 及自己的会话线程 |
| UI 检查 | `crates/ui-lint`、`.cargo/config.toml` 和 `plugin/Cargo.toml` 中的构建配置。五种模板都自带，首次编译前按下节准备 |
| 工具链和依赖 | 工程根目录的 `rust-toolchain.toml`、`Cargo.toml`、`Cargo.lock` |

首次体验可以原样编译。示例的 `echo` 动作只回传输入文字，默认值「合成选中文字」来自清单。对外发布前请更换示例发布者、许可证、显示名称和 ID，保留应附的许可声明。若要实现上面的英文大写需求，按[清单和 Rust 代码示例](actions.md#接收命令面板正文)将命令面板正文映射到 `text`，再修改 `echo` 分支。

<a id="从旧模板升级到-r18"></a>

### 从旧模板升级

用新版 SDK 在新目录创建同类型工程。按[升级已有工程](ui.md#升级已有工程)迁入原插件的业务代码、清单、资源和必要依赖，保留新工程的构建入口、工具链、锁文件和 `crates/ui-lint`。使用新的输出目录重新构建。旧版 EXE 与回执不能混用。

窗口工程保留新模板的 `crates/ui`、`.cargo/lesportal-ui.sha256` 和 `plugin/Cargo.toml` 中的 Kit 配置。旧代码若直接对开窗调用使用 `?` 或匹配 `Ok`，先按[异步开窗](ui.md#异步开窗)等待任务完成，再处理结果。

## 准备 UI 编译检查器

保留 `crates/ui-lint/ui.policy`、`driver/reviewer.pub` 与 `driver/Trust.ps1` 在工程内的相对位置。`Prepare.ps1` 校验审批签名和受保护文件，首次运行还会在当前 Windows 用户的 CNG 密钥存储中创建不可导出的 ECDSA P-256 构建密钥 `LesPortal.UI.Builder.v1`。五种模板共用本机构建身份。脚本生成 `.cargo/lesportal-ui-tools.txt`，将本工程的审批和两个编译工具的 SHA-256 一起签名。不要从旧模板复制工具或签名文件。私钥不写入工程或 ZIP。工程只能从可信来源取得，先用解压出来的 SDK 执行 `ui-check`，再运行工程内的脚本。

在 x64 MSVC 开发者终端的 PowerShell 中进入生成的工程根目录。先检查源码和配置，再编译检查器。以下操作适用于全部五种模板，包括无窗口插件。只对可信工程执行脚本。

```powershell
Set-Location -LiteralPath $project
& $sdk ui-check .
if ($LASTEXITCODE -ne 0) { throw '请检查源码、规则版本和构建配置' }
rustup component add --toolchain 1.100.1 rustc-dev llvm-tools
if ($LASTEXITCODE -ne 0) { throw '请先安装所需 Rust 组件' }
powershell -NoProfile -ExecutionPolicy Bypass -File crates/ui-lint/driver/Prepare.ps1
if ($LASTEXITCODE -ne 0) { throw 'UI 编译检查器准备失败' }
```

Rust 组件在同一台机器的同一套工具链中只需安装一次。`Prepare.ps1` 会在工程的 `.cargo` 目录生成并核对 `lesportal-ui-driver.exe` 和 `lesportal-ui-compiler.exe`。每个新工程、换机器或工具链、升级检查规则后都要重新运行该脚本。保留模板的 `.cargo/config.toml`，从工程根目录执行 Cargo，避免环境变量或其他包装器覆盖编译入口。

## 编译并生成可导入的 ZIP

```powershell
& $sdk check $manifest
if ($LASTEXITCODE -ne 0) { throw '按提示修正清单、资源或 UI 源码后重试' }
cargo build --release --target x86_64-pc-windows-msvc --target-dir target
if ($LASTEXITCODE -ne 0) { throw 'Rust 编译失败' }
$exe = Join-Path $project 'target\x86_64-pc-windows-msvc\release\lesportal-sdk-minimal.exe'
& $sdk verify-artifact . $exe
if ($LASTEXITCODE -ne 0) { throw '编译回执与当前工程或 EXE 不匹配' }
$zip = Join-Path $project 'first-echo-0.1.0.zip'
& $pack -Manifest $manifest -Executable $exe -OutputZip $zip -Sdk $sdk -ErrorAction Stop
Get-FileHash -LiteralPath $zip -Algorithm SHA256
```

首次编译会按模板实际使用的依赖精简 `Cargo.lock`，请保留生成后的锁文件。离线机已缓存全部依赖时给首次构建加 `--offline`。锁文件稳定且依赖齐备后才能同时使用 `--locked --offline`。保留 EXE 旁边的 `.lesportal-ui` 目录。只把打包后的 ZIP 交给使用者，源码和回执留在开发端。

如果本机策略禁止执行 `Package-Plugin.ps1`，且允许使用 SDK 和 .NET，可以保留原策略，改用下面的命令打包。沿用编译成功后的变量，确保 `$zip` 尚不存在。若上面的脚本已成功，直接跳到下一节。

```powershell
$bundle = Join-Path $project ('package-' + [guid]::NewGuid().ToString('N'))
& $sdk package $manifest $exe $bundle
if ($LASTEXITCODE -ne 0) { throw '插件目录生成失败，请停止打包' }
Add-Type -AssemblyName System.IO.Compression.FileSystem -ErrorAction Stop
[IO.Compression.ZipFile]::CreateFromDirectory($bundle, $zip, [IO.Compression.CompressionLevel]::Optimal, $false, [Text.Encoding]::UTF8)
Get-FileHash -LiteralPath $zip -Algorithm SHA256
```

仅在所有命令成功后交付 ZIP 和校验值。打包失败时保留已有产物，重试请改用新文件名。

## 在 Host 里查看结果

1. 确认来源可信。打开 LesPortal 主窗口，在侧栏的「导入插件」中选 ZIP，选择 `first-echo-0.1.0.zip`。首次校验通过后直接安装并启用。
2. 默认按 `Ctrl+Alt+Space`，或使用自己的命令面板快捷键。搜索「回显文本」并执行。原始模板应返回 `{"text":"合成选中文字"}`，在任务中心按执行 ID 查看本次结果。
3. 改成英文大写版后，在命令面板输入 `Hello` 并选择对应正文候选，预期结果为 `HELLO`。已装过同 ID 示例时先递增版本、重新编译并改用新 ZIP 文件名。

[打包与验收](packaging.md)提供其余模板的 EXE 名、离线准备、模拟命令、升级及失败处理。未安装 Host 时可以只执行隔离模拟，记录实机验收待完成。
