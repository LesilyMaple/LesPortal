# 打包、排错与用户验收

## 从工程生成包

首次创建工程可直接照[快速开始](quickstart.md)操作。已有项目从其根目录开始，使用同版开发包中的 `lesportal-sdk.exe` 和 `Package-Plugin.ps1`。升级 SDK 时先[同步检查器及构建入口](ui.md#升级已有工程)。默认编译产物位于 `target\x86_64-pc-windows-msvc\release`。更改了 Cargo 二进制目标名时，按实际产物选择 `$exe`。

| 模板 | 默认产物 | 隔离模拟用的动作和输入 | 预期 |
| --- | --- | --- | --- |
| `minimal` | `lesportal-sdk-minimal.exe` | `echo`、`selection.json` | 返回合成选中文字 |
| `action` | `lesportal-sdk-action.exe` | `settings-summary`、`empty.json` | 使用普通默认值，`secretConfigured` 为 `false` |
| `window` | `lesportal-example.exe` | `echo`、`selection.json` | 只回显，实际开窗在 Host 中验收 |
| `background` | `lesportal-sdk-background.exe` | `status`、`empty.json` | 模拟器未授权后台，`active` 为 `false` |
| `ai` | `lesportal-sdk-ai.exe` | `status`、`empty.json` | 初始 `status` 为 `idle`，不发送请求 |

以下命令沿用快速开始中的 `$sdk`、`$pack`、`$project`、`$manifest`、`$exe` 和 `$zip`。请在工程根目录运行。已跑完快速开始时，直接跳到“模拟真实进程”，无需再次生成同名 ZIP。

1. 运行 `& $sdk check $manifest`。检查身份字段、格式、公开动作输入输出和附加文件。找到对应的 Rust 源码包时还会执行 [UI 源码检查](ui.md#检查插件源码)。按报错中的 JSON 路径或源码位置修正后重试。实际宿主的 API 兼容性、可用特性和依赖须另行确认。
2. 首次构建或规则升级后先[准备 UI 编译检查器](quickstart.md#准备-ui-编译检查器)。在生成工程根目录运行 `cargo build --release --target x86_64-pc-windows-msvc --target-dir target`。首次构建允许 Cargo 精简锁文件。模板把清单嵌入 EXE，改版本或其他清单字段也必须重新编译。命令失败就停止，不能接着打包之前留下的 EXE。
3. 需要可分发 ZIP 时运行 `& $pack -Manifest $manifest -Executable $exe -OutputZip $zip -Sdk $sdk -ErrorAction Stop`。脚本调用 SDK 的 `package`，核对插件源码、编译回执、Windows x64 PE、文件布局和摘要，然后归档已校验的内容。保存它打印的 SHA-256。归档根目录直接包含 `manifest.json`。勿手动压缩整个工程或再套一层目录。
4. 需要模拟或导入目录时用下方的 `package`。两个入口均使用尚不存在的输出路径。契约通过和生成 ZIP 都不会自动执行模拟。

### 核对编译回执

编译检查通过并链接成功后，编译器在 EXE 所在目录的 `.lesportal-ui` 子目录写入 `<SHA-256>.json`。文件名使用 **EXE 的 SHA-256 小写十六进制值**。当前模板使用第 4 版签名证明。签名覆盖包名、Cargo 二进制目标、程序摘要、源码输入、审批策略、编译器、包装器与参数摘要、构建公钥以及共享布局约束的校验结果。打包器还读取 EXE 的只读 `.lpui` 节，核对包名、目标和输入指纹。旧产物请重新构建。独立 ZIP 脚本会把 `UI-CHECK.json` 中的 SDK、规则和共享库摘要与当前开发包核对。可在工程根目录单独核对。

```powershell
& $sdk verify-artifact . $exe
if ($LASTEXITCODE -ne 0) { throw '请检查编译回执、源码和 EXE 是否匹配' }
```

`package` 和 ZIP 脚本都要求找到对应的源码包。模板的输入指纹覆盖所有工作区成员的源码、资源、清单、检查器、工作区配置及锁文件。变更后需要重新构建。在原构建账户打包。普通开发者换机时，带上源码和锁文件，重新运行 `Prepare.ps1` 并在新输出目录重新构建。单独复制证明不能让另一台机器信任本机开发密钥。回执留在开发端，无须登记到 `packageFiles`。回执可发现产物混用，发布者身份仍需另行核实。

### 附加文件与许可

- `entrypoint` 是包内相对 EXE 路径，由打包器从指定的编译产物复制，最大 128 MiB。清单本身最大 256 KiB。
- 模型、DLL、许可证等按 `packageFiles` 逐个登记，文件位于清单所在目录下对应的相对路径。填写 `path`、字节数 `size`、64 位十六进制 `sha256`。最多 254 个附加文件，每个最多 512 MiB，合计最多 1 GiB。使用普通文件，避免重解析点、绝对路径和重复路径。
- 以下命令在已有 `assets/NOTICE.txt` 时生成单项内容。把结果作为 `packageFiles` 数组中的一项写回清单，再重新编译。

```powershell
$item = Get-Item -LiteralPath (Join-Path (Split-Path -Parent $manifest) 'assets\NOTICE.txt')
[ordered]@{
    path = 'assets/NOTICE.txt'
    size = $item.Length
    sha256 = (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
} | ConvertTo-Json
```

核实插件自身许可并保留随附代码的版权和许可，逐项检查所分发的第三方库、字体、图标、模型和运行库。开发包的 `THIRD-PARTY` 记录 SDK 工具本身的依赖。窗口工程还需按实际构建使用的版本核对 GPUI Kit、GPUI Fast 及其依赖的许可材料。不要把环境文件、设备路径、密钥或正式用户数据装入 ZIP。

只在清单中引用[内置图标 ID](actions.md#动作图标)时，Host 提供图形。窗口插件若嵌入了 GPUI Kit 图标，分发时请保留开发包中 `THIRD-PARTY/LICENSE-LUCIDE` 的 Lucide 和 Feather 版权及许可。可以把该文件复制为工程的 `plugin/package/assets/LICENSE-LUCIDE.txt`，按上面的步骤登记 `packageFiles`。

### 离线编译

联网准备机先在同一工程完成首次编译并保留精简后的 `Cargo.lock`，再运行 `cargo fetch --locked`。在离线机准备同一工具链（含 `rustc-dev` 和 `llvm-tools`）、MSVC、Windows SDK 以及匹配的 Cargo 缓存。需要搬运缓存时复制 Cargo 主目录中的 `registry/index`、`registry/cache` 和 `registry/src`，不要复制凭据。保持模板的 `.cargo/config.toml` 原样，不能向其中加入依赖源替换配置。

在离线机的 x64 MSVC 开发者终端进入工程根目录，重新执行 `powershell -NoProfile -ExecutionPolicy Bypass -File crates/ui-lint/driver/Prepare.ps1`。工具准备成功后运行 `cargo build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target`。修改依赖后重新准备缓存和锁文件。

## 通过 GitHub Releases 分发更新

首次安装仍由用户导入可信 ZIP。用户检查更新时，Host 分页查询[更新源](manifest.md#声明更新源)所指仓库的正式 Releases，同一仓库的插件共用查询结果。每个插件按自身的版本号选择最高兼容新版，发布顺序和仓库的 Latest 标记不影响选择。

以 `org.example.notes` 从 `1.2.2` 升到 `1.2.3` 为例。

1. 保持 `pluginId` 不变，将清单的 `version` 改为 `1.2.3`，重新编译和打包。只发布稳定的三段 SemVer 版本，不带预发布或构建后缀。
2. 将 `org.example.notes-1.2.3-win-x64.zip` 上传为 Release 附件。一个批次可用 `plugins-20261218` 之类的标签，同时上传其他插件各自版本的 ZIP。不要上传源码压缩包代替插件包。
3. 核对 GitHub 提供的附件大小、SHA-256 与实际 ZIP 一致。同一插件同一版本的重复附件仅在大小和摘要一致时合并。缺少有效摘要或同版内容冲突会导致该插件检查失败。

**附件命名**　推荐使用完整 ID。上例也识别 `notes-1.2.3.zip` 和 `lesportal-notes-1.2.3.zip`。三种格式都可在扩展名前加 `-win-x64`。文件名中的版本须与清单一致。只有一个插件 ZIP 时，也可用 `v1.2.3` 或 `1.2.3` 标签配合不带版本的 `notes.zip`。标签和附件名各限 180 个 ASCII 字符，以字母或数字开头，其余字符只用字母、数字、点、下划线和连字符。Host 跳过草稿、预发布及 LesPortal 主程序和 SDK 附件。

**检查与更新**　Host 按版本降序检查新版，通过 HTTP 范围请求读取 ZIP 目录与清单，核对插件 ID、版本、平台要求、必要依赖和[数据迁移范围](lifecycle.md#升级与迁移)。分段响应需返回 HTTP 206 和匹配的 `Content-Range`。每个候选最多读取 12 个 128 KiB 的块。检查不会安装插件。用户选择更新后，Host 下载整包并复核大小、摘要和包内身份。若网络无法分段读取，可核实来源和摘要后手动导入 ZIP。

## 模拟真实进程

`simulate` 接受**已打包的目录**，使用合成输入创建独立运行目录。它会真正执行插件，只对可信程序使用。它不连接正式 Host 数据库，也不能阻止原生插件自行访问本机资源。用户或工作区限制测试时，交付以下操作和预期结果，记录“未执行”。

```powershell
$bundle = Join-Path $project ('bundle-' + [guid]::NewGuid().ToString('N'))
& $sdk package $manifest $exe $bundle
if ($LASTEXITCODE -ne 0) { throw '插件目录生成失败' }
$runs = Join-Path $project 'dev-runs'
& $sdk simulate $bundle echo (Join-Path $project 'fixtures\selection.json') $runs
```

原始 `minimal` 应返回 `{"text":"合成选中文字"}`。再分别运行以下两条，预期均以非零退出码结束。第一条得到 `OCR_UNAVAILABLE`，第二条在应答后中断子进程，得到 `PLUGIN_EXITED`。

```powershell
& $sdk simulate $bundle echo (Join-Path $project 'fixtures\missing-ocr.json') $runs
& $sdk simulate $bundle echo (Join-Path $project 'fixtures\selection.json') $runs --interrupt-after-accept
```

每次调用都会显示执行 ID 和单独的 `lesportal-sdk-*` 目录。查看其中的 `events.log`、`standard`、`cache` 和 `cache/temp`。排查时只提供脱敏步骤、版本、执行 ID 和错误码。桌面焦点、真实后台、密钥、跨插件依赖和模型服务在 Host 中验收。

| 现象 | 下一步 |
| --- | --- |
| `--version` 无法识别或没有 `minimal` | 核对 EXE 路径，换回当前开发包中的整套工具 |
| `check` 提示未执行 UI 源码检查 | 从完整工程运行 `& $sdk ui-check $project`，再使用原始清单。缺少源码时无法打包 |
| UI013 或缺少新增依赖的元数据 | 核对直接和传递依赖、来源及锁文件。普通依赖缓存不全时运行 `cargo fetch --locked`。新增 UI 库、过程宏和生成器按[依赖规则](ui.md#依赖和生成代码)处理 |
| UI016、UI017 或 UI018 | 按[共享入口](ui.md#选择共享入口)迁移绘制、缩放和动态样式。检查布局和实际命中范围 |
| UI019 | 审批、受保护文件或编译工具对不一致。清理自定义包装器或链接器覆盖，从同版 SDK 恢复原件后重新运行 `Prepare.ps1` |
| UI020 | 签名、构建账户或构建输入不匹配。恢复完整 SDK，在同一账户重新生成 Release 产物和证明 |
| UI015 或找不到编译检查器 | 核对工程根目录、工具链、`.cargo/config.toml` 和编译器环境变量，重新运行 `Prepare.ps1`。回执丢失且 Cargo 复用旧产物时，换一个新的 `--target-dir` 完整构建，更新 `$exe` 路径后核对回执 |
| `--locked` 要求更新锁文件 | 首次生成后让 Cargo 在本工程裁剪锁文件，后续保留新锁文件 |
| 找不到 MSVC、Windows 库或着色器工具 | 确认已在 VS x64 环境中启动终端，检查 `cl.exe`、`link.exe` 和所需 Windows SDK 组件 |
| `INPUT_INVALID` 或 `OUTPUT_INVALID` | 检查具体字段。模拟输入不自动补齐清单默认值，业务返回须符合输出契约 |
| `MANIFEST_INVALID /extensions/lesportal.actionIcons` | 检查映射键是否为当前公开动作 ID。用同包的 `lesportal-sdk icons` 查询并复制第一列，删掉不再使用的映射 |
| `REGISTRY_INVALID` | 核对目标 EXE、内嵌清单与外部清单，重新编译并改用新的输出目录 |
| `VERSION_INCOMPATIBLE` | 核对 `hostApi`、`wireProtocol`、必需特性与实际支持的 Host 版本 |
| `NO_INTERACTIVE_DESKTOP`、`AI_NOT_CONFIGURED` | 对照[窗口](ui.md)与[能力](capabilities.md)中的模拟限制，按需转到真实 Host |
| 执行期间退出 | 查 `events.log` 中最后一步、执行 ID 和错误码。`injected_exit` 表示主动中断。模拟器的 `$LASTEXITCODE` 属于 SDK，模拟日志不记录插件进程退出码。在 Host 中复现时，从任务中心的诊断查看实际退出码 |

## 用户验收与交付记录

- **独立开发**　在没有主仓库的可写目录按快速开始生成工程。分别以五种模板和不同 ID 执行 `new`、`check`、Release 构建及 ZIP 打包。按上表逐项模拟。对 AI 生成的英文大写示例输入 `Hello`，预期为 `HELLO`，无需读取选区、剪贴板或模型连接。
- **无效清单**　在可丢弃副本中分别删除 `pluginId`、将 `actions[0].output.type` 改为无效类型。分别执行 `check`、`package` 和 ZIP 脚本。每次使用新的输出路径。三者都应报错，正式目录和 ZIP 不应生成。恢复清单后重编。
- **导入、切换和升级**　从可信来源取得 ZIP 后比对 SHA-256。在免安装版的独立验收库中导入插件 ZIP，核对动作库、命令面板、轮盘和快捷键。用同 ID 的更高正式版本重新导入，检查原启停、后台选择、兼容设置和绑定。另见[升级与数据](lifecycle.md)。更新目录只服务已安装插件。
- **额外能力**　按实际功能选择[设置、敏感值与风险策略](security.md)、[后台与 AI](capabilities.md)、[主题和焦点](ui.md)的验收步骤。确认禁用后不能再发起调用，卸载前看清数据保留选择。
- **多动作图标**　核对公开动作的图形与自动配色。在轮盘一格只覆盖底色，再从动作库换图形。命令面板和该格应同步更新图形，单格底色保持原样。切换亮暗主题、重启和升级后核对图形与颜色，恢复跟随后应重新使用上层设置。

交付时记录源码位置、SDK 及 Host API 版本、插件 ID 与版本、权限和用途、ZIP 及其 SHA-256、实际执行过的场景及结果。另列未执行项、已知限制和复现步骤。首次选包后会直接安装启用，请在导入前核实发布者与来源。
