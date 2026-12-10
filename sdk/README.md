# LesPortal 离线 Rust 插件 SDK

SDK 包包含 `lesportal-sdk.exe`、`Package-Plugin.ps1` 和本指南。生成器内嵌 Rust 模板与对应版本的协议源码。SDK 自身建项目、校验及从已编译的 EXE 制作插件包均可离线执行。自行编译生成的项目还需要固定的 Rust 1.98.1 x64 MSVC 工具链、Windows SDK，以及本机 Cargo 缓存或预先配置的本地依赖镜像。窗口模板额外使用 GPUI Kit 0.10.0。

## 模板与独立示例

| `new` 种类 | 公开动作 | 正式发行的独立示例 |
| --- | --- | --- |
| `action` | `echo` 回显合成文字。`settings-summary` 显示设置状态，`confirm-receipt` 演示高风险策略，`providers` 和 `require-timer` 查询能力 | `LesPortal-Action-M3-win-x64.zip` |
| `background` | `status` 提供 `sdk.timer` 能力，返回后台授权状态与活动秒数。收到 Host 后台授权后开始计时，撤销授权后停止累积 | `LesPortal-Background-M3-win-x64.zip` |
| `window` | 回显、打开独立 GPUI 窗口、读取已获准的原选区、生成合成文件链接 | `LesPortal-Example-M3-win-x64.zip` |
| `ai` | 用一条固定文本演示全文、流式与单次后台调用，结果显示字符数、片段数和执行 ID | 单独导入 AI SDK 示例包 |

### 使用平台 AI 服务

先在 Host 导入并启用官方 AI 文本服务提供者，从「平台设置 → AI 服务」添加 DeepSeek 或兼容连接，设置自己的 Key、模型和默认连接。模型名可以手填。「获取模型」请求服务端列表，「验证模型」发送一条可能计费的短文本。更换默认连接对下一次请求生效。

运行 `lesportal-sdk new ai org.example.ai-consumer <新目录>` 可以生成可编译的消费插件。清单声明 `ai.chat` 权限和同名会话特性，并依赖标准能力 `ai.chat` 的 `[1.0.0, 2.0.0)` 版本。流式消费插件同时协商会话特性 `ai.chat.stream`，在能力依赖的 `requiredFeatures` 声明 `stream`。将依赖的 `affectedActionIds` 限定为实际发送文本的动作。SDK 和 Host 支持 `system`、`user`、`assistant` 三种文本消息，一次最多 128 条，内容合计最多 256 KiB。

```rust
use lesportal_sdk_runtime::{ActionContext, ActionError, AiMessage};
use std::ops::ControlFlow;

fn generate(cx: &mut ActionContext<'_>, prompt: String) -> Result<String, ActionError> {
    let messages = vec![AiMessage { role: "user".into(), content: prompt }];
    let reply = cx.ai().stream(messages, |chunk| {
        // 在这里将增量文本发送给插件自己的界面。
        let _ = chunk;
        ControlFlow::Continue(())
    })?;
    Ok(reply.text)
}
```

全文调用使用 `cx.ai().complete(messages)?`。成功时 `AiReply` 提供最终全文、`finish_reason`、可选的上游用量和子执行 ID。流式回调返回 `ControlFlow::Break(())` 即可停止；要在首段返回前取消，向 `with_cancellation` 传入可跨线程复制的 `AiCancellation`，需要停止时调用 `cancel()`。中断和失败返回 `ActionError`，可读取 `code()` 并通过任务中心核对执行记录。消费插件应按用户选择显示或保存回复，保持正文及 Key 不进入自身诊断。

独立 GPUI 窗口同时处理前台消息、输入修改和 AI 回复时，可在插件的会话线程使用 SDK 的 `ai_chat_start` 构造请求、用 `AiReply::from_result` 解码匹配的终态。保留窗口对应的前台执行，在编辑、重新提交、关窗时用该次请求 ID 发送取消，丢弃迟到的回复。[窗口会话示例](../plugins/translation/src/session.rs)

在 Host 中执行示例的「完整文本调用」和「流式文本调用」。两者应返回字符数、结束原因和子执行 ID；流式结果的 `chunks` 应大于零。打开任务中心，在生成时取消，请检查父子执行终态。SDK 隔离模拟器没有正式连接，调用会得到 `AI_NOT_CONFIGURED`。

需要后台 AI 的插件额外声明 `backgroundServices` 和 `runtime.control`。SDK 在 Host 开启常规后台服务后，按 `Plugin::background_interval` 调用 `background_tick`，该上下文发起的请求由 Host 核对独立的后台 AI 授权。验收时先开启示例的常规后台服务，执行「安排一次后台 AI 调用」再「查看后台调用结果」，未授权应为 `AI_BACKGROUND_DENIED`。到「平台设置 → AI 服务」给该插件授权后重复操作，应得到 `completed`，撤销后下一次再次被拦截。示例每次只在用户安排后发送一条固定消息。[完整可编译示例](examples/ai/src/main.rs)

以上示例分别解压并从 Host 的“导入本地插件”选择清单所在目录。用户启用后可从插件库执行相应动作。窗口关闭后可继续调用插件。后台示例通过平台的后台授权开关启停，并可再次执行 `status` 查看结果。

### 在本机验收设置与敏感值

1. 导入无窗口动作包，核对声明的 `settings.secret.read` 与 `capability.query`。在“插件设置”中修改“显示名称”，切换“显示提示”，把“显示条数”改为 `25`。另试 `101`，应提示超出范围并保留 `25`。
2. 在“演示密钥”中输入一段专用于验收的唯一合成标记并保存。界面应显示“已加密保存”，再次点“输入新值”时输入框应为空且遮蔽输入。普通设置和敏感设置均在下次启动插件时生效。
3. 启用插件，已在运行时先停用，再启用。执行“查看设置生效状态”。预期 `label`、`enabled` 和 `limit` 对应保存值，`secretConfigured` 为 `true`。全新档案未保存演示密钥时为 `false`。该动作只返回密钥存在与否。
4. 从“任务与诊断”导出本地报告，退出 Host。用文本编辑器在报告和日志中查找本次唯一标记，预期零命中。若使用已有 SQLite 查看工具，以只读方式打开便携数据目录中的 `platform.sqlite`，运行以下查询。预期只返回 `1`、`1`，无需读出加密字段。

```sql
SELECT plain_json IS NULL AS has_no_plaintext, length(sealed) > 0 AS has_ciphertext
FROM plugin_settings
WHERE plugin_id = 'org.lesportal.sdk.action' AND setting_key = 'access-token';
```

普通设置由运行时按声明读取 `LESPORTAL_PLUGIN_SETTINGS_JSON`，敏感设置经单独的 IPC 请求读取。插件通过 `ActionContext::setting` 取得普通值或清单默认值，通过 `read_secret` 读取自身声明的敏感项。示例在返回布尔状态后即释放收到的值。

### 在本机验收高风险授权与能力依赖

- **高风险策略。** 选择“高风险确认演示（仅回执）”。在“每次确认”策略下，执行后取消应不启动调用，再执行并点“确认执行一次”应得到 `{"acknowledged":true}`。将策略改为“拒绝”，发起调用应被拦截。切换“允许”，再次执行应直接返回相同回执。该动作声明 `destructive`，实现只构造 JSON 回执。
- **缺少提供者。** 仅启用无窗口动作包，运行“查询可用计时能力”应得到 `{"providers":[]}`。“查看必需计时能力的提供者”受 `timer-provider` 约束，此时不可执行。该必需依赖只作用于 `require-timer`，同一插件的 `echo` 仍能运行。
- **找到与失去提供者。** 导入并启用后台包，等候运行就绪。两项查询应都列出 `org.lesportal.sdk.background`、版本 `1.0.0` 和动作 `status`。声明要求能力 `sdk.timer` 版本在 `[1.0.0, 2.0.0)` 且包含特性 `elapsed`。停用后台包后，普通查询恢复空列表，限定依赖的动作重新不可执行。后台计时授权单独控制是否累积秒数。
- **指定另一个插件的公开动作。** 使用独立的 `LesPortal-Runtime-A/B/C-M3-win-x64.zip`（各自一包）。A 的 `relay` 依赖 `org.lesportal.runtime-b/relay`，B 的 `relay` 依赖 C 的同名动作。先启用 A，查看缺失的具体目标，再按 C、B 顺序启用。A 的 `relay` 应恢复，输入 `{"fail":true}` 可在任务中心追至 C 的 `LEAF_FAILED`，各级用根 ID 和父执行 ID 关联。
- **核对 Host API 依赖。** 在自己按下节生成的动作项目中，为清单的 `dependencies` 数组追加下列一项。重编打包并启用，该 Host 缺少合成特性 `example.missing` 时，只有 `echo` 受这项依赖限制。将该特性改成当前 Host 的 `actions.invoke`，递增插件版本、重编并在 Host 升级至新包，`echo` 应恢复。

```json
{"dependencyId":"host-action-api","kind":"hostApi","targetId":"host","versionRange":{"minInclusive":"0.1.0","maxExclusive":"0.2.0"},"required":true,"affectedActionIds":["echo"],"requiredFeatures":["example.missing"]}
```

## 创建及编辑

在已载入 VS x64 编译环境的 PowerShell 中，进入解压后的 SDK 目录。以下命令使用新的工作目录。

```powershell
$sdk = (Resolve-Path -LiteralPath '.\lesportal-sdk.exe').Path
$pack = (Resolve-Path -LiteralPath '.\Package-Plugin.ps1').Path
$project = Join-Path $env:TEMP ('LesPortal-SDK-' + [guid]::NewGuid().ToString('N'))
& $sdk new action org.example.selection $project
if ($LASTEXITCODE) { throw '项目生成失败' }
Set-Location -LiteralPath $project
& $sdk check plugin\package\manifest.json
cargo build --offline --release --target x86_64-pc-windows-msvc
if ($LASTEXITCODE) { throw 'Rust 编译失败' }
```

生成的工程自带 `Cargo.toml`、`Cargo.lock` 和 `rust-toolchain.toml`。第一次构建会按所选模板裁剪随附的锁文件，成功后可对同一工程使用 `--locked --offline`。工具链按随附配置提前安装。要把依赖转移至离线开发机，可先在准备机的同一生成工程进行依赖准备，使用 `cargo vendor --locked vendor`，依 Cargo 输出将 source replacement 写入工程的 `.cargo/config.toml`，一起复制源码、`vendor` 和锁文件。Windows 原生编译工具另装于开发机。

把以下文件交给自己的编辑器或外部 AI 即可修改插件，编译和签发步骤由本地开发者执行。

- `plugin/package/manifest.json` 定义稳定 `pluginId`、版本、入口程序、角色、能力、权限、公开动作契约与中文资源。发布后的同一插件保留 ID，行为或类型有破坏性变化时更新动作契约版本。
- `plugin/src/main.rs` 是动作及后台模板的业务入口。按清单的动作 ID 分派，在输入和返回值之间实现业务逻辑。IPC 注册、身份核对、重复执行检查和后台授权处理位于生成工程的 `sdk/runtime`。窗口模板的 `plugin/src/session.rs` 与 `window.rs` 将 IPC 和 GPUI 窗口生命周期分开。
- 窗口模板自带 `lesportal_ui::ScrollContainer`。在有高度约束的父容器中，可以用 `ScrollContainer::vertical(div().id("results").size_full().child(content))` 创建纵向视口。横向视口用 `horizontal`。等高虚拟列表用 `uniform_list(list, &handle)` 并将句柄保存在视图里，便于键盘定位。自定义控件将滚动句柄保存在 `Entity<ScrollHandle>`，把同一句柄绑定给内部视口并传入 `tracked`。每个独立视口使用稳定且唯一的元素 ID。
- `fixtures/selection.json`、`fixtures/missing-ocr.json`、`fixtures/empty.json` 均为合成输入。向外部工具提供需要编辑的源码和合成样本即可。

例如，可让外部编辑器为 `echo` 增加可选布尔参数 `uppercase`。同步调整清单的 `input.properties`、Rust 处理函数和一份合成输入，再运行 `check` 和离线构建。模板在编译时嵌入清单。更改清单后需重编 EXE，使运行时注册与正式包中的契约一致。

### 声明动作支持的触发入口

在 `actions` 数组的对应动作上设置 `supportedEntrypoints`。例如，仅供轮盘和全局快捷键使用的动作可加入以下字段。

```json
{"supportedEntrypoints": ["wheel", "shortcut"]}
```

三个可选值为 `palette`（命令面板）、`wheel`（轮盘手势）和 `shortcut`（全局快捷键）。省略字段表示支持三个入口，空数组表示三个入口都不提供。各项须唯一，填写未知值或重复值会导致清单校验失败。插件声明限定用户可选择的范围。实际轮盘槽位、组合键及各入口的启用由用户配置。跨插件公开调用仍由 `visibility`、依赖和授权控制。

首次采用该字段时，使用支持它的 SDK 重新生成或更新工程中的 `crates/protocol`，用同一份清单重编插件并重新打包。安装方需要支持该字段的 Host。旧 Host 会因未知的动作字段拒绝导入新包。继续兼容旧 Host 的插件包可省略该字段。

### 声明插件作者与版本发布时间

在 `manifest.json` 的 `extensions` 对象中加入以下成员。作者和发布时间可以单独提供。使用 RFC 3339 填写本版本实际发布的时间，包含 `Z` 或数值时区偏移。

```json
{
  "lesportal.metadata": {
    "author": "示例工具团队",
    "publishedAt": "2026-12-09T10:00:00+08:00"
  }
}
```

用户在插件设置页的详情图标上可查看这些资料。作者缺省时，Host 显示 `publisher.name` 并标注「发布者」。版本发布时间缺省时省略该行。已有插件包可以继续使用，支持该扩展的 Host 会展示新资料。

## 生成正式包

```powershell
$manifest = Join-Path $project 'plugin\package\manifest.json'
$exe = Join-Path $project 'target\x86_64-pc-windows-msvc\release\lesportal-sdk-action.exe'
$bundle = Join-Path $project 'package-0.1.0'
& $sdk package $manifest $exe $bundle
if ($LASTEXITCODE) { throw '正式包门禁失败' }
& $pack -Manifest $manifest -Executable $exe -OutputZip (Join-Path $project 'selection-0.1.0.zip') -Sdk $sdk
```

后台与窗口模板的默认编译产物分别为 `lesportal-sdk-background.exe`、`lesportal-example.exe`。清单中的 `entrypoint` 决定它在包内的名称和相对路径。

`check` 使用 Host 的生产 Manifest 解析器，核对身份、兼容声明、各公开动作的契约以及随包文件。`package` 校验 Windows x64 PE 入口并生成正式目录。ZIP 包装脚本使用相同的打包门禁，使用新输出名，失败时保留已有输出。

需要随包交付运行库、模型或许可证时，在清单的 `packageFiles` 数组中为每个文件填写 `path`、`size` 和 `sha256`。路径相对于清单所在目录，字节数取自文件长度，摘要为 SHA-256 的 64 个十六进制字符。最多 254 个附加文件，每个最多 512 MiB，合计最多 1 GiB。入口 EXE 单独按 `entrypoint` 声明，最多 128 MiB。SDK 会把通过校验的文件复制到正式包或模拟目录中的相同位置。

Host 导入时核对 ZIP 或目录的成员和摘要。启动插件、切换升级版本或回退时，同一份清单决定需要复核的文件。省略 `packageFiles` 的旧包延续原内容散列。卸载只清理清单中记录的程序文件和空目录。

将 `$bundle` 直接作为 Host 的导入目录，或解压分发 ZIP 后选择包含 `manifest.json` 的目录。核对来源、发布者和权限后启用。使用外部 AI 生成的源代码仍按本地原生程序的信任流程处理。

## 维护者重复分包

平台分包脚本保留 `-Milestone M1`、`-Milestone M2`，新增 `-Milestone M3`，使用独立输出目录。首次发布仍在该目录直接生成 ZIP。再次发布到同一目录时，脚本将通过全部门禁的产物写入 `LesPortal-releases/<时间与唯一标识>`，再原子更新 `LesPortal-M3-latest.json`（M1、M2 使用各自的指针）。旧样例、用户保留的便携数据和之前成功的 ZIP 继续存在。要从脚本获取本次发布路径，可使用下列命令。

```powershell
$releaseRoot = Resolve-Path -LiteralPath 'target\m3-packages'
$current = Get-Content -LiteralPath (Join-Path $releaseRoot 'LesPortal-M3-latest.json') -Encoding UTF8 -Raw | ConvertFrom-Json
Join-Path $releaseRoot $current.directory
```

模板界面资源使用 `zh-CN`，开发 CLI 的命令和稳定错误码保留英文。为公开动作添加本地化名称时，同步保留清单中的资源键及对应语言文本。

## 用隔离目录模拟真实动作

```powershell
$runs = Join-Path $project 'dev-runs'
& $sdk simulate $bundle echo (Join-Path $project 'fixtures\selection.json') $runs
& $sdk simulate $bundle echo (Join-Path $project 'fixtures\missing-ocr.json') $runs
& $sdk simulate $bundle echo (Join-Path $project 'fixtures\selection.json') $runs --interrupt-after-accept
```

第一条输出真实插件返回的 JSON。第二条由模板返回 `OCR_UNAVAILABLE`，表示合成输入缺少文本。第三条在 SDK 收到接受应答后结束本次开发子进程，报告 `PLUGIN_EXITED`。后二者预期为非零退出码。对于其他公开动作，传入其清单允许的输入，例如后台模板的 `status` 配合 `fixtures/empty.json`。模拟器默认授予一次前台动作调用，后台服务保持未授权。

隔离模拟器使用空的本地能力注册表与密钥存储。`providers` 在此返回空列表，`settings-summary` 使用普通设置默认值并报告 `secretConfigured:false`，`require-timer` 返回 `PROVIDER_UNAVAILABLE`。插件之间的依赖门禁、高风险策略及 Windows 加密存储按上文在正式 Host 验收。

每次运行使用新的 `lesportal-sdk-*` 子目录，包含程序副本、`standard`、`cache`、`cache/temp` 与 `events.log`。模拟器使用独立命名管道校验进程与注册，调用真实的公开动作，校验输出并关闭子进程。插件可通过 `LESPORTAL_PLUGIN_DATA_DIR`、`LESPORTAL_PLUGIN_CACHE_DIR` 和 `LESPORTAL_PLUGIN_TEMP_DIR` 使用对应目录。诊断文件记录执行 ID、阶段、退出情况和稳定错误码。参数正文与返回正文只用于本次调用。成功结果显示在终端。开发过程不会读写正式平台的 SQLite 或给插件提供正式数据目录。原生插件以本机用户权限运行，程序自行访问的外部文件仍由开发者控制。

若 `INPUT_INVALID`，先按 JSON 路径修正合成输入；若 `REGISTRY_INVALID`，核对清单与 EXE 是否来自同一次编译；若 `OUTPUT_INVALID`，核对业务返回值与 `output`。更改后用新包目录重新打包再模拟。

## 验收门禁

使用同一项目的可丢弃副本进行两次负例。先删掉 `pluginId`，另一次将 `actions[0].output.type` 改为不受支持的类型，在每种情况下分别调用 `check` 和 `package`，并指定尚不存在的输出路径。预期返回非零、给出原因，目标目录或 ZIP 均不产生。恢复合法清单并重编后可生成正式包。单独记录已执行的模拟场景、结果、正式包 SHA-256 和成功导入的版本。

## 用命令面板输入原文

处理文本的公开动作可以把 `palette.textInput` 放入清单的 `optionalFeatures`，并在 `extensions` 中声明要填入的字符串字段。例如翻译插件使用以下扩展。

```json
{"palette.textInput":{"translation.open":{"field":"text","match":"nonEmptyText"}}}
```

用户输入正文后，面板在普通匹配之后显示额外的正文候选。选择该候选会把当前输入填到声明的字段，原选区不会覆盖它。按完整标题或 ID 搜索动作仍可走普通入口。只打开面板或继续输入时，正文保持在面板中。可使用相同的可选字符串字段接收 `contextInputs.selection`，使轮盘和快捷键共用该动作。安装包可参考[翻译插件清单](../plugins/translation/package/manifest.json)。

## 插件窗口前台交接

Windows 窗口模板和独立示例的 `open-window` 动作支持 `windows.foregroundHandoff`。将能力放入 `optionalFeatures`，并在 `extensions` 中把动作绑定到清单里的首个窗口。只在双方握手成功、实际收到 `windows.foreground.invoke` 时启用交接。普通 `action.invoke` 沿用该版本插件原有的开窗流程。

```json
{
  "windows.foregroundHandoff": {
    "open-window": {"windowId": "example", "mode": "normal"}
  }
}
```

上例是 `extensions` 的内容。普通窗口先无激活地创建并完成布局，再把当前执行 ID、声明的窗口 ID 和真实 HWND 通过 `windows.foreground.ready` 交给 Host。收到 `windows.foreground.proceed` 后，窗口所属 UI 线程核对调用仍有效、前台仍与 `expectedForeground` 相符，调用 `lesportal_ui::request_window_foreground` 一次，并用 `windows.foreground.attempted` 返回结果和可取得的系统码。

Host 以实际前台窗口确认成功。收到 `windows.foreground.result` 的 `activated` 后，可以聚焦输入框或返回 `opened`。同一执行的重复通知只能生效一次。取消、失败、超时或连接断开时收回本次准备的窗口，丢弃迟到通知。开窗交接只限于用户刚触发的首个窗口。截图的 `mode: "capture"` 还要求原有桌面交互许可、轮盘退场和桌面重绘完成后才取屏。[SDK 窗口示例](../examples/process-plugin/src/window.rs) · [会话处理](../examples/process-plugin/src/session.rs)

SDK 模拟器完成注册后，会对已协商的前台窗口动作返回 `NO_INTERACTIVE_DESKTOP`，在日志写入 `status=noDesktop`。实际前台、键盘焦点和多屏截图在 Host 的桌面入口验收。[模拟器](../crates/sdk/src/simulate.rs)

## 向触发时的前台窗口发送组合键

把 `input.foregroundChord` 同时声明为必需特性和权限，在 `extensions.input.foregroundChord` 中将每个公开动作 ID 映射到一个固定组合键。动作须使用 `privileged` 和 `cooperative`，并声明必需特性 `actions.cancel`。当前支持的八种组合见[浏览器操作清单](../plugins/browser/package/manifest.json)。

动作处理函数调用 `cx.send_foreground_chord()?`。SDK 请求仅携带执行 ID。Host 从本次执行的清单和触发快照取得按键及目标，并对重复请求返回同一份回执。命令面板收起、轮盘松手或用户松开呼出快捷键后，原窗口的身份及前台变化记录必须仍能核实。中途切换窗口、来源缺失或输入条件失效会取消发送。SDK 模拟器返回 `NO_DESKTOP`。

同时声明 `diagnostics.events` 可在本地诊断查看该执行的 `CHORD_*` 步骤，以及 Windows 提供的 `WIN32_*` 十六进制系统错误码。输入被部分接受时按失败处理，调用方应保留该次终态，避免重复提交按键。

## 剪贴板回贴与独立历史目录

独立窗口动作可在清单中声明 `clipboard.paste` 权限及同名必需特性，使用 `privileged` 风险和协作取消。动作保持在途直至用户选用或收起浮窗，复用原有授权策略。从前台插件窗口将内容写入系统剪贴板后，允许 Host 恢复前台，向 Host 发送 `clipboard.paste.request`，携带本次 `executionId`、Windows 剪贴板 `sequence` 和插件自己的 `panelWindow`。目标身份由 Host 在触发时保存。应用名、窗口标题及插件指定的目标句柄都不能代替原窗口。

同一执行的回贴请求至多发键一次。Host 回应 `clipboard.paste.result`，其中 `status` 为 `sent`、`targetUnavailable`、`clipboardChanged` 或 `inputRejected`，可附 `systemCode`。回复 `sent` 表示已发出按键。插件在收到回复后收窗并提交不含内容的状态。用户主动收起可发送 `action.cancelled`。模拟器为回贴返回 `targetUnavailable`。

声明必需特性 `storage.privateHistory` 的插件可从 `LESPORTAL_PLUGIN_HISTORY_DIR` 读取其专属便携历史目录。该目录跨安装数据代共享，独立于升级快照。业务负责兼容已有格式、保护未知版本和清理全部派生文件；探测与待切换会话在正式激活前不修改它。模拟器提供隔离目录。插件需要用户管理后台授权时，可协商 `runtime.backgroundSettings`，从已接受的交互调用发送 `runtime.backgroundSettings.open` 和本次执行 ID，Host 打开本插件的管理页，用户自行操作授权。

## 截图动作的桌面交互会话

交互式截图动作在清单中声明 `screen.capture` 权限、`privileged` 风险和 `cooperative` 取消。将 `desktop.interaction` 与 `actions.cancel` 列入 `requiredFeatures` 并在注册时确认。动作照常由命令面板、鼠标轮盘、插件库或已配置的快捷键发起。临时窗面与最终图片由插件进程管理。

1. 收到 `action.invoke` 后立即回复 `action.accepted`。沿用同一帧身份与 `executionId` 发送 `desktop.interaction.begin`。
2. Host 核对当前运行代、在途执行及授权，等待此次入口退场与桌面合成确认，随后回复 `desktop.interaction.ready`。只有 `error` 为空时才能冻结画面并展示选择窗口。另一执行正在占用桌面时返回 `INTERACTION_BUSY`，授权失效时返回 `INTERACTION_DENIED`，桌面环境缺失时返回 `INTERACTION_UNAVAILABLE`，窗口或桌面合成没有及时就绪时返回 `INTERACTION_NOT_READY`。无桌面的 SDK 模拟器返回 `INTERACTION_UNAVAILABLE`。
3. 排他选择期间 Host 将右键交还桌面。插件关闭遮罩、转入滚动截取或录制时，发送 `desktop.interaction.end` 提前归还右键。每个执行至多创建一次会话。执行结束或管道断开也会释放占用。
4. 用户退出已开始的交互时，插件完成清理并发送 `action.cancelled`。Host 发出的 `action.cancel` 同样需要真实的终态回执。图片由插件按明确的用户操作复制或保存，IPC 返回完成方式和尺寸等元数据。Host 的文本复制反馈只读取字符串结果或顶层 `text` 字符串。
