# LesPortal 插件 SDK

用 Windows x64 上的 Rust 工程制作可导入的 LesPortal 插件。**下载开发包即可开始，无须下载 Host 源码。** 普通用户只需使用 LesPortal 的「导入插件」选择可信插件 ZIP，开发包本身不能作为插件导入。

## 第一次使用

1. 核对开发包 ZIP 的 SHA-256 后，解压到独立目录。保留 EXE、`.lesportal-ui`、`UI-CHECK.json`、`crates/ui-lint`、`Package-Plugin.ps1` 和 `skills` 的相对位置。开发包中的 `.lesportal-ui` 记录 SDK 自身的编译回执，每个插件构建时会另外生成自己的回执。文件缺失时请重新解压完整开发包。
2. **交给 AI**　将下面的需求连同开发包目录交给能读取本地文件的编程工具。支持 Skill 的工具可加载整个 [lesportal-plugin-dev](skills/lesportal-plugin-dev/SKILL.md) 文件夹。复制后还需告诉工具原开发包的位置。
3. **自己编写**　跟着[快速开始](skills/lesportal-plugin-dev/references/quickstart.md)创建首个工程，从 `echo` 回显做到可导入的 ZIP。再按[打包与排错](skills/lesportal-plugin-dev/references/packaging.md)检查模拟和实际效果。

> 阅读 `skills/lesportal-plugin-dev/SKILL.md`，帮我做一个把命令面板输入的英文转成大写的 LesPortal 插件。先检查本机能否编译，保留源码，生成 Release ZIP，告诉我怎样导入和验证。

`lesportal-sdk.exe` 内置五套模板和相应协议源码。创建工程和检查源码可离线执行。**打包必须同时具备匹配的工程源码、EXE 和编译回执。** 编译需要 Rust 1.100.1、x64 MSVC、Windows SDK 和可用的 Cargo 依赖。窗口开发还需 `fxc.exe`。仅使用外部 AI 帮你编程，无须在 LesPortal 配置模型。

五种模板都要在首次构建前准备 UI 编译检查器。用 x64 MSVC 开发者终端进入**生成的工程根目录**，执行以下两条命令。第一条为当前工具链安装组件，第二条在本工程创建编译工具。每个新工程和每次规则升级后都要执行第二条。详见[准备 UI 编译检查器](skills/lesportal-plugin-dev/references/quickstart.md#准备-ui-编译检查器)。

```powershell
rustup component add --toolchain 1.100.1 rustc-dev llvm-tools
powershell -NoProfile -ExecutionPolicy Bypass -File crates/ui-lint/driver/Prepare.ps1
```

## 模板与独立示例

| `new` 模板 | 适用需求 | 示例入口 |
| --- | --- | --- |
| `minimal` | 从一个不申请额外权限的只读动作起步 | `echo` 返回合成文字 |
| `action` | 设置、敏感值、高风险策略、能力查询 | `settings-summary`、`confirm-receipt`、`providers` 等 |
| `window` | 独立 GPUI 窗口、焦点交接、选区和结果文件 | `open-window` |
| `background` | 调整后台状态、提供 `sdk.timer` 能力 | `status` |
| `ai` | 通过 Host 调用已配置的模型 | `complete`、`stream`、`schedule-once`、`status` |

每种模板都能生成独立工程。按业务删去不用的示例动作、权限和依赖。不要沿用示例发布者、许可占位符或官方插件身份对外发布。

`window` 模板通过 GPUI Kit 1.0.0 使用 GPUI Fast 0.1.24。保留模板的依赖声明和锁文件，按[异步开窗](skills/lesportal-plugin-dev/references/ui.md#异步开窗)处理窗口创建、取消和焦点交接。其余四种模板无需添加图形依赖。

## 命令速查

以下参数名需换为实际值，PowerShell 中从解压目录调用 `.\lesportal-sdk.exe`。

```text
lesportal-sdk --version
lesportal-sdk icons [关键词]
lesportal-sdk new <minimal|action|window|background|ai> <pluginId> <新工程目录>
lesportal-sdk ui-check <工程目录>
lesportal-sdk verify-workspace <工作区根目录>
lesportal-sdk verify-artifact <工作区根目录> <编译后的EXE>
lesportal-sdk check <manifest.json>
lesportal-sdk package <manifest.json> <编译后的EXE> <新插件目录>
lesportal-sdk simulate <插件目录> <公开动作ID> <合成输入JSON文件> <日志父目录> [--interrupt-after-accept]
```

`--version` 报告 SDK 版本和 Host API。配套包在 `VERSION.txt` 记录同一信息。每个插件另有自身版本和兼容范围。`check` 检查清单和附加资源，`package` 生成可供模拟的目录，分发 ZIP 用同包的 `Package-Plugin.ps1`。清单有任何修改都应重新编译。模拟会启动真实原生进程，仅对可信代码执行。

同一 SDK 版本可能有多个修订。工程模板、检查器和打包器应取自同一开发包。旧工程按[迁移说明](skills/lesportal-plugin-dev/references/quickstart.md#从旧模板升级)更新并重新构建。窗口工程保留配套的 `.cargo/lesportal-ui.sha256` 和原版 `crates/ui`。

生成工程时先做 UI 源码检查，编译时再检查宏展开、类型解析后的调用以及生成文件。首次构建让 Cargo 精简模板锁文件，后续可用 `--locked`。保留 EXE 同目录下的 `.lesportal-ui/<EXE 的 SHA-256>.json`。普通插件使用构建时的 Windows 账户打包，换机后重新准备工具并构建。`verify-artifact` 可独立核对回执，`package` 和 ZIP 脚本还会检查对应的插件源码和清单。只有清单和 EXE 时无法打包。[打包与回执](skills/lesportal-plugin-dev/references/packaging.md#核对编译回执)

开发时用 `ui-check` 检查生成的工程根目录或独立 Rust 包。升级 SDK 时可用 `verify-workspace` 单独核对工程内的检查器是否匹配当前 SDK。检查器匹配后还需执行源码检查。详见[检查范围和旧模板迁移](skills/lesportal-plugin-dev/references/ui.md#检查插件源码)。

## 插件开发规范

人和 AI 共用以下资料。支持直接读取 Markdown 的编辑器可跳过 Skill 安装。

五种模板均执行 LesPortal 的[正式 UI 稳定基线](skills/lesportal-plugin-dev/references/ui.md#正式稳定基线)。无窗口插件也要保留检查入口。开发窗口时复用随包组件与令牌，缺少能力时向共享库维护者反馈。

| 想做什么 | 必读资料 |
| --- | --- |
| 准备工具链、编译第一个插件 | [快速开始](skills/lesportal-plugin-dev/references/quickstart.md) |
| 填写插件 ID、版本、权限、依赖、中文资源 | [清单与兼容性](skills/lesportal-plugin-dev/references/manifest.md) |
| 设计动作、参数、入口、取消和结果 | [动作与输入](skills/lesportal-plugin-dev/references/actions.md) |
| 给多个公开动作设置不同的默认图标 | [动作图标](skills/lesportal-plugin-dev/references/actions.md#动作图标) |
| 创建窗口、复用组件、处理主题和焦点 | [窗口与界面](skills/lesportal-plugin-dev/references/ui.md) |
| 运行后台服务、选择数据目录、升级或迁移 | [生命周期](skills/lesportal-plugin-dev/references/lifecycle.md) |
| 查询能力、接入 AI、发键、置顶、回贴或截图 | [平台能力](skills/lesportal-plugin-dev/references/capabilities.md) |
| 管理敏感设置、限制权限、脱敏诊断 | [权限与诊断](skills/lesportal-plugin-dev/references/security.md) |
| 准备离线依赖、模拟、生成 ZIP、复核升级 | [打包与验收](skills/lesportal-plugin-dev/references/packaging.md) |

## 接入与验收举例

### 给公开动作设置默认图标

Host 为动作和命名配置提供「选择图标」。无窗口插件也能直接使用。插件有多个公开动作时，请为每个动作选择容易区分的默认图标。在开发包根目录运行 `.\lesportal-sdk.exe icons 剪贴板`，将第一列的 ID 填入清单顶层的 `extensions["lesportal.actionIcons"]`。修改动作 ID 时同步更新映射。参见[字段示例与校验](skills/lesportal-plugin-dev/references/actions.md#动作图标)。

当前离线目录收录 GPUI Kit 1.0.0 的 1,830 个图标，常用项在前。原有图标 ID 可继续使用。也可直接查看开发包根目录的 `action-icons.json`。开发独立窗口时可复用 [`lesportal_ui::IconPicker`](skills/lesportal-plugin-dev/references/ui.md#在独立窗口选择图标)，由插件保存自己页面中的选择。

SDK 0.1.0 R5 的 `window` 模板演示了如何为插件内部条目选择图形和配色。公开动作仍只声明图标 ID。Host 根据用途给内置图标配色，并自动适配主题、列表圆角方底和轮盘圆底。用户可单独覆盖图形、图标色或背景色。

### 声明动作支持的触发入口

动作的 `supportedEntrypoints` 可以限制命令面板、轮盘和快捷键。省略时三个入口均可配置。旧 Host 可能拒绝未知字段，支持旧版本时先核对目标 Host。[声明规则](skills/lesportal-plugin-dev/references/actions.md#标识与入口)

### 声明插件作者与版本发布时间

在 `extensions` 中填写 `lesportal.metadata`。作者省略时，详情显示发布者。发布时间省略时隐藏该行。[字段和日期示例](skills/lesportal-plugin-dev/references/manifest.md#按用途补全声明)

### 通过 GitHub Releases 提供插件更新

在清单的 `extensions` 中[声明公开仓库](skills/lesportal-plugin-dev/references/manifest.md#声明更新源)，按[发布约定](skills/lesportal-plugin-dev/references/packaging.md#通过-github-releases-分发更新)上传带插件 ID 和版本的 ZIP。一个仓库可发布多个插件，Host 分别查找各自的最高兼容正式版。用户可在「插件管理 → 更多 → 更新源」中指定或覆盖仓库地址。

### 用命令面板输入原文

将 `palette.textInput` 映射到动作的普通字符串字段。输入文字后选择正文候选应传入该文字，按动作名搜索仍可走常规入口。[动作输入](skills/lesportal-plugin-dev/references/actions.md)

### 使用平台 AI 服务

新版 Host 内置 `ai.chat`，无需安装额外插件。先在「平台设置 → AI 服务」开启服务，配置默认连接、模型和 API Key。运行「完整文本调用」与「流式文本调用」，核对字符数、结束原因和子执行 ID，流式调用还应收到片段。生成期间取消后在任务中心核对父子任务终态。实际请求可能计费。[流式处理与后台授权](skills/lesportal-plugin-dev/references/capabilities.md#使用平台-ai-服务)

### 向触发时的前台窗口发送组合键

动作每次只请求清单中绑定的固定组合。中途切到其他程序时应取消，避免重发。[声明与按键清单](skills/lesportal-plugin-dev/references/capabilities.md#向触发时的前台窗口发送组合键)

### 剪贴板回贴与独立历史目录

回贴操作绑定用户最初触发动作的目标。历史目录跨升级共享，清理时记得处理派生文件。[回贴和历史](skills/lesportal-plugin-dev/references/capabilities.md#剪贴板回贴与独立历史目录)

### 在本机验收设置与敏感值

使用 `action` 示例，把「显示条数」改为 `25`，再输入 `101` 应被拦截。为演示密钥保存一段唯一的合成标记。重新启用后执行「查看设置生效状态」，预期 `limit` 为 `25`，`secretConfigured` 为 `true`。重新输入密钥时应显示空白输入框，任务诊断和本地日志均不应出现该标记。

### 在本机验收高风险授权与能力依赖

- `confirm-receipt` 只构造回执。默认直接返回 `{"acknowledged":true}`。「每次确认」下取消应停止，确认后返回回执。「拒绝」应拦截调用。
- 仅启用 `action`，预期 `providers` 返回空列表，`require-timer` 不可执行，`echo` 可用。另行导入 `background` 后应列出其插件 ID、能力版本 `1.0.0` 和动作 `status`。关闭后台只停止计时，停用插件才移除提供者。
- 在 `action` 工程的顶层 `dependencies` 数组中追加下列项。若该 ID 已安装，先递增插件版本，再重编、打包并导入。缺少示例特性时，新增依赖只限制 `echo`。将特性换成 `actions.invoke`，再次递增插件版本，重编、打包并升级，动作应恢复。

```json
{"dependencyId":"host-action-api","kind":"hostApi","targetId":"host","versionRange":{"minInclusive":"0.1.0","maxExclusive":"0.2.0"},"required":true,"affectedActionIds":["echo"],"requiredFeatures":["example.missing"]}
```

## 分发与信任

发行包根目录的 `LICENSE` 适用于 LesPortal 自有代码，`THIRD-PARTY` 收录 SDK 构建依赖与 Rust 标准库的许可资料，`THIRD-PARTY/LICENSE-LUCIDE` 收录 Lucide 与 Feather 图标许可。发布自己的插件时另行核对实际依赖和资源。原生插件以当前 Windows 用户权限运行。首次选包通过校验后会直接安装启用，同 ID 的更高版本可直接升级。请在导入前确认来源。
