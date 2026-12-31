# LesPortal

面向 Windows 10/11 x64 的插件驱动桌面效率平台。用户可以通过键盘命令面板和 24 位鼠标轮盘调用同一注册动作。完整 ZIP 随附可离线安装的官方插件。开发者用 Rust 编写插件，自定义窗口使用 GPUI。

[下载与数据位置](#下载与数据位置) · [更新主程序](#更新主程序) · [使用插件](#使用插件) · [源码构建](#从源码构建-host) · [发布](#一键发布) · [开发文档](#开发文档)

## 下载与数据位置

本版只提供免安装 ZIP。从 [GitHub 稳定版](https://github.com/LesilyMaple/LesPortal/releases/latest) 下载完整包 `LesPortal-Standalone-<版本>-win-x64.zip`，对照同页的 `SHA256SUMS.txt` 核对摘要。本分支的新版解压到独立可写目录后，运行 `LesPortal.exe`。已发布的历史版本请以对应发行说明为准。文件名带 `Update` 的包用于更新，SDK 供插件开发者使用，GitHub 自动生成的 `Source code` 压缩包仅含发行记录。

正式版首次正常打开后，默认在当前用户登录 Windows 时启动到托盘，不显示主窗口。可在「平台设置 → 开机自启动」关闭。准备移动或删除程序时，建议先关闭此开关，移动后在新位置按需开启。

**默认资料库是程序旁的 `UserData/`。** 正常退出后，复制整个程序目录即可带走资料库。使用自定义位置时，还要单独复制资料库。如果找不到原路径，普通启动时重新选择实际目录。跨电脑后，Windows 无法解密的密钥需要重填，外部脚本、解释器、FFmpeg 和剪贴板引用的外部文件需在目标机可用。详见[存放位置与迁移](docs/05_安全与隐私/安全与数据.md#资料库的位置与迁移)。

| 位置 | 用途 |
| --- | --- |
| `LesPortal.exe` | 主程序 |
| `App/` | 许可材料、随附插件、诊断和更新恢复点。只有自定义位置需要 `location.json` |
| `UserData/Data/` | 平台设置、快捷键、轮盘、插件业务数据和历史 |
| `UserData/Plugins/` | 已安装插件程序 |
| `UserData/Updates/` | 插件更新收件箱 |

在「平台设置 → 数据存储」可分别打开资料库、个人数据和插件目录。「更改位置」直接使用所选文件夹。选空目录会复制当前库，选已有资料库会切换到该库。「恢复默认位置」对程序旁的 `UserData/` 采用同样规则。先核对确认页的路径和操作，重启后再检查插件和设置。原库保留，两份库不会合并。

## 更新主程序

首次从旧目录结构切换时，请退出程序，完整备份旧程序和实际资料库，把新版完整 ZIP 解压到新的独立目录。当前版本未提供旧库导入或自动迁移。旧版无法通过应用内更新切换到新版目录结构。

**后续更新**使用 `host-v2.json`，在「关于与更新」操作。首次提示中可关闭默认开启的「每天自动检查主程序更新」。也可随时点「检查更新」。应用内只接受更高版本。

- 在线更新时，核对版本和说明后点「下载更新」。
- 离线更新时，将同一次发行的 `host-v2.json` 和 `LesPortal-Host-Update-<版本>-win-x64.zip` 按原名放在同一文件夹。点「选择本地更新包」并选中 ZIP。

校验通过后保存工作，点「重启并更新」。主程序更新只替换 `LesPortal.exe` 和 `App/Resources/` 中的许可材料，保留位置配置、插件和资料库。更新后可到「插件管理」点「检查更新」。有可用恢复点时可从「关于与更新」回退。请先备份当前库，恢复旧数据库可能丢失升级后的改动。

## AI 服务

当前源码已将 AI 文本生成内置到主程序。打开「平台设置 → AI 服务」即可管理开关、模型连接和后台授权。全新安装默认关闭。Windows 0.1.4 及更早版本仍使用独立插件。升级后保留原连接和密钥，沿用原先的启停和逐次确认选择。原来选择「拒绝」的用户升级后服务保持关闭。

1. 选择「添加 DeepSeek 连接」或「添加兼容连接」。兼容服务需支持模型列表和文本生成接口，HTTPS 地址可带路径前缀，例如 `https://example.org/v1`。
2. 填写自己的 API Key 并保存。开启 AI 服务后，可点「获取模型列表」选择模型，也可直接填写模型 ID。选择要共用的连接并点「设为默认」。更改服务地址后需重新填写 Key。
3. 如需检查连接，点「验证模型（可能计费）」。这会向所选模型发送固定文本 `Reply with OK.`，实际生成一次回复。验证和业务调用都可能产生费用。遇到错误可用执行 ID 在「平台设置 → 任务与诊断 → 诊断」排查。

保存设置不会发起请求。调用 AI 时，主程序把插件提交的文本发送给所选服务，插件无需读取 Key。更换默认连接只影响后续请求。取消请求时，服务商可能已处理部分内容。

关闭 AI 服务后仍可编辑连接，新请求、模型列表和验证均停用。插件的后台 AI 授权默认关闭，可按插件单独开启。打开「每次调用前确认」后，前台调用需逐次确认，后台请求即使已获授权也会被拦截。[插件接入方法](sdk/README.md#使用平台-ai-服务)

## 随附插件

当前源码的 Windows 完整包收录截图、剪贴板历史、脚本动作、窗口置顶、音量混音器、翻译、智能搜索、快速预览和文件解锁器。实际随附版本以该批次的签名目录为准。与 0.1.4 相比，浏览器操作已停止发行，AI 文本生成已[内置到主程序](#ai-服务)。

首次使用全新数据目录时，随附插件离线安装，默认全部停用。勾选需要的项目后点「启用所选插件」，也可点「暂不启用」，稍后在「插件管理」中启用。随附插件可以卸载，升级主程序时不会自动装回。成功预装后会清理随附安装包，保留签名索引。需要重装时，从原始完整包的 `App/Bundled/` 提取，或从 [GitHub Releases](https://github.com/LesilyMaple/LesPortal/releases) 下载对应插件的 ZIP，再到「插件管理」中导入。

- [智能搜索](plugins/smart-search/README.md)支持从选区或命令面板识别网址、网盘分享、路径和算式。首次搜索普通文字前，请在「插件设置 → 智能搜索」选择预设引擎或填写自定义网址。搜索词将发送给所选引擎。
- [翻译](plugins/translation/README.md)从 0.5.18 起需要主程序支持新增来源。在「插件设置 → 翻译」可多选免密钥的 UApiPro、B站翻译、腾讯翻译君、MyMemory 和已配置的[平台 AI](#ai-服务)。全新安装默认不选来源，未选时不会外发原文。翻译时原文会发送给每个选中的服务，请勿提交敏感内容。
- 启用剪贴板历史后会在后台记录复制的文字、图片和文件路径，可随时暂停。
- [文件解锁器](plugins/file-unlocker/README.md)可查看本地文件或文件夹被哪些程序使用。在资源管理器或桌面选中目标，从命令面板、轮盘或快捷键执行「查看文件占用」。先保存工作、关闭相关文档，再重新检查。强制结束会影响整个进程。
- [截图与录屏](plugins/screenshot/README.md#设置录屏工具)的 OCR、二维码和长截图可离线使用。录屏需自行安装兼容的 Windows FFmpeg 6.0 或以上正式版。在「插件管理」点击「截图」，在详情的「录屏设置」中选择、检测并确认保存。官方插件包不附带 FFmpeg。

## 使用插件

「插件管理」只列出已安装的插件。可按名称、用途、ID 或作者搜索，按状态或类型筛选，按名称或状态排序。点击插件名称打开详情，从「提供的功能」可跳到动作库配置快捷键和轮盘。侧栏「插件设置」只列出有专属设置的插件，停用后仍可找到。

手动安装时，在「插件管理 → 导入插件」选择 ZIP 包或开发目录，也可将单个包或目录拖进主窗口。Host 校验通过后直接安装并启用。请在选包前核对来源。

想自己做插件，可单独使用 [LesPortal 插件 SDK](sdk/README.md)。[快速开始](sdk/skills/lesportal-plugin-dev/references/quickstart.md)带你从一个只读动作生成可导入的 ZIP。也可以让 AI 阅读 [lesportal-plugin-dev](sdk/skills/lesportal-plugin-dev/SKILL.md)，在独立工程中完成开发。开发包无需导入 Host。

**配置更新源**　插件默认使用[作者在清单中声明的仓库](sdk/skills/lesportal-plugin-dev/references/manifest.md#声明更新源)。随附插件都指向 [LesPortal](https://github.com/LesilyMaple/LesPortal)。在插件所在行点「更多 → 更新源」，填写可信的公开 GitHub 仓库地址，例如 `https://github.com/owner/repo`。保存后只对这个插件生效。清空并保存即可恢复默认。没有更新源时仍可手动导入新版。

**检查更新**　点击「检查更新」后，Host 从 GitHub Releases 查找每个插件的最高兼容正式版。检查时读取发布信息，分段查看 ZIP 目录与清单，不会安装。某个仓库检查失败时，其他仓库仍可检查。点插件行的「更新」或批量更新按钮才下载、校验和升级。批量更新包含筛选外的插件，请核对按钮标明的总数和旁边的筛选外数量。失败时点「查看失败项」，在对应行查看原因。原生插件以当前用户的权限运行，更新前请核对仓库归属和[发布附件](sdk/skills/lesportal-plugin-dev/references/packaging.md#通过-github-releases-分发更新)。

手动升级时，直接导入同一插件的更高版本，或在对应行点「更多」，选择「从 ZIP 包升级」或「从目录升级」。手动和自动升级共用队列，发布者变化或新增权限时也会直接升级。升级保留原来的启用或停用状态。已停用的插件在升级期间也会短暂运行候选程序，供 Host 检查数据迁移和运行状态。

卸载时，在对应行选择「更多 → 卸载」。卸载会清除自定义更新源，默认保留参数和标准数据。重新安装相同 `pluginId` 的插件可恢复兼容配置。如有保留数据、强停记录或待恢复的升级，可在「插件管理」中查看相应提示和「维护与恢复」。

支持后台服务的插件默认开启后台运行。在插件详情的「权限与运行」中可以关闭，重启和升级后保留选择。「已启用」表示插件开关已开，「可用」表示动作可以调用，实际后台状态见「概况 → 后台服务」。后台 AI 调用默认关闭，单独在「平台设置 → AI 服务」中管理。[剪贴板历史的记录状态](plugins/clipboard/README.md#使用) · [AI 连接和调用](#ai-服务)

## 应用黑名单

打开「平台设置 → 应用黑名单 → 添加应用」，搜索应用名称、进程名，或输入完整的 `.exe` 文件名。可一次选择多个应用。规则忽略大小写，同名程序的所有实例共用一条规则。

在黑名单中按应用名称或进程文件名搜索，再选「已启用」或「已暂停」。数量随搜索词变化。添加成功后回到全部规则。

**勾选表示屏蔽。** 新增应用默认勾选三项。要在绘图软件中保留所有键盘操作，只勾选「轮盘手势」即可。

| 勾选项 | 生效范围 |
| --- | --- |
| 动作快捷键 | 应用在前台时，暂停绑定到动作和命名配置的全局快捷键。 |
| 命令面板 | 应用在前台时，暂停面板唤起键。仍可从托盘手动打开面板。 |
| 轮盘手势 | 前台应用或右键按下位置的应用有此限制时，保留原生右键操作。拖动中切入受限应用会取消轮盘。 |

修改立即保存。取消全部勾选可暂停规则，「⋯ → 移出黑名单」可删除规则。切换到其他应用后按其规则恢复入口。原有键位、轮盘场景和后台服务设置都会保留。

如果 Windows 无法识别前台应用，LesPortal 会暂时停用当前黑名单中任一规则勾选的入口。例如所有规则都只屏蔽轮盘时，未知窗口里仍可使用键盘入口。切回能识别的应用后恢复按该应用的规则判断。

## 高权限窗口兼容

要在以管理员身份运行的前台窗口中右键拖动唤起轮盘，可打开「平台设置 → 外观与窗口 → 高权限窗口兼容」。新用户和升级用户默认都关闭。免安装版可直接使用，无需移动程序或数据。

开启时和之后每次启动 LesPortal 时，Windows 可能要求授权。辅助进程与主程序共用同一个 EXE，授权前请核对程序来源和路径。只有辅助进程申请管理员权限，主程序和插件权限不变。取消授权或辅助进程断开后，普通窗口的轮盘仍可用。开关会保留原选择，需要重试时先关闭再开启。

兼容范围限于普通桌面上能核验的管理员窗口。[应用黑名单](#应用黑名单)、全屏和受保护窗口限制仍然生效。轮盘能显示也不保证发按键、回贴等操作能送达。[权限边界](docs/05_安全与隐私/安全与数据.md#信任边界与授权)

## 使用命令面板

默认按 `Ctrl+Alt+Space` 唤起独立面板，输入动作、配置或插件名称，用方向键选择，按 `Enter` 执行。鼠标可以直接点击结果。按 `Alt+Enter` 或点击「更多操作」可收藏命令、编辑配置或绑定快捷键。具体选项取决于所选动作。拖动搜索框左侧的放大镜可移动面板，在输入框内拖动可选择文字。

在主窗口的「命令面板」设置页可更改唤起快捷键、排序和失焦后的窗口行为。点击「打开命令面板」进入独立浮窗，在浮窗中搜索并执行动作。

默认大小下，列表显示六行图标和名称。重名时名称中会补充来源。悬停可查看完整名称和来源。

## 操作反馈与诊断

首次截图会直接进入框选。等待插件窗口期间，保持原窗口在前台并按 Esc 可取消冷启动交接。如果 Windows 拒绝激活窗口，按提示重新调用即可。

保存、同步和复制成功后默认不弹提示。置顶等难以直接看出的变化会在指针附近短暂显示。失败时先看当前操作处的提示。没有操作界面时，Host 会给出简短的处理建议。插件的系统通知默认关闭，可在插件详情的「诊断与反馈」中单独开启。

需要排查时，进入「平台设置 → 任务与诊断」，点击筛选栏的「诊断」，可在对应的任务下复制执行 ID，也可打开平台日志目录。Host 的操作故障写入公开版程序旁的 `App/Runtime/host-diagnostics.log`，日志达到 1 MiB 时轮换，保留上一份。记录包含操作步骤、时间、进程号和可取得的执行 ID、系统错误码。输入、输出和密钥不会写入这个日志。

## 从源码构建 Host

在 Windows x64 上准备 rustup、Visual Studio 2022 的 MSVC v143 x64 C++ 工具集，以及包含 `fxc.exe` 的 Windows SDK。在已加载 x64 MSVC 环境的 PowerShell 中进入仓库根目录，执行以下命令。[Rust 工具链](rust-toolchain.toml) · [工作区依赖锁文件](Cargo.lock)

```powershell
rustup toolchain install 1.100.1-x86_64-pc-windows-msvc --profile minimal
rustup component add --toolchain 1.100.1 rustc-dev llvm-tools rust-docs
powershell -NoProfile -ExecutionPolicy Bypass -File crates/ui-lint/driver/Prepare.ps1
cargo +1.100.1-x86_64-pc-windows-msvc build --release --locked --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-host -p lesportal-sdk
.\target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-host.exe
```

首次构建需要下载依赖。工具链和 Cargo 依赖都已在本机缓存时，可给 `cargo build` 加上 `--offline`。Fast 0.1.24 使用 Rust 1.100 稳定的 `std::mem::DropGuard`。编译检查器与工具链版本配套，切换后需重新执行 `Prepare.ps1`。打包需要 `rust-docs` 中的标准库许可。上述命令构建本机版本。制作公开发行包请使用[Windows 打包流程](#制作-windows-发行包)。

## UI 规范检查

开发新功能、插件或 SDK 模板前，先读[正式 UI 稳定基线](docs/03_界面与交互规范/共享组件与交互规范.md#正式稳定基线)。页面统一使用 [lesportal-ui](crates/ui/src/design.rs) 的控件和设计令牌。缺少能力时先扩展共享库，再迁移同类调用方。新增官方插件必须登记工作区和构建检查，不得为单个页面或插件关闭规则。

修改主程序或官方插件的反馈入口时，运行 `python -X utf8 scripts/check_architecture.py`。CI 使用同一入口。ARCH007～014 检查任务、表单和设置，ARCH015～026 覆盖交接、桌面队列、插件重试及原生提示边界。范围与人工验收见[操作反馈规范](docs/03_界面与交互规范/共享组件与交互规范.md#窗口内操作反馈)。

首次构建请先按上节准备工具。切换机器、更新固定工具链或修改 `crates/ui-lint/driver` 后，重新运行 [Prepare.ps1](crates/ui-lint/driver/Prepare.ps1)。脚本只在编译检查器时为指定的驱动 crate 启用 `rustc_private`，结束时恢复原来的环境变量。两个本地程序和签名记录 `.cargo/lesportal-ui-tools.txt` 一起保存在 `.cargo/`，请勿提交或在工作区之间复制。Cargo 要从工作区根目录或其子目录运行，以加载[仓库配置](.cargo/config.toml)。请清除额外的编译器包装器、链接器和 `RUSTC_BOOTSTRAP` 覆盖。打包脚本使用 `python -X utf8 scripts/release_build.py --prepare-ui` 在构建前核对工具和策略，按需重新准备。

主程序、共享组件库、官方插件、SDK 和模板的 Cargo 构建自动执行[共享组件规则](docs/03_界面与交互规范/共享组件与交互规范.md#强制检查)。在已加载 MSVC 的仓库根目录运行以下命令，可检查全仓并为当前克隆启用提交钩子。已有自定义钩子时，将 `.githooks/pre-commit` 的调用合并到原入口。

```powershell
cargo run --locked --release -p lesportal-ui-lint -- workspace .
cargo check --locked --release --workspace --all-targets
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/Install-UiTrust.ps1 -Checker target/release/lesportal-ui-lint.exe
```

第一条命令检查所有源文件，单包检查可将末尾参数替换为 `package plugins/clipboard`。`lesportal-ui-lint runtime` 单独校验共享尺寸与交互状态。实际几何检查在窗口预绘制时运行。[十层检查](docs/03_界面与交互规范/共享组件与交互规范.md#十层检查与边界)覆盖主程序、共享库、官方插件、SDK 和五种模板。

[安装脚本](scripts/Install-UiTrust.ps1)核验签名后把检查器、验证脚本、审批基线、公钥和钩子安装到 Git 元数据目录的 `lesportal-ui-trust` 中，并设置当前克隆的 `core.hooksPath`。钩子校验完整暂存区和独立审批记录。仅从可信检出安装，更新已审核的规则后重新准备工具、构建并安装。已配置其他钩子的克隆应保留原有调用。

### Windows 图形后端与构建核验

Host、使用 GPUI 的插件和窗口示例统一通过 GPUI Kit 1.0.0 启用 Fast 0.1.24。Windows 后端包含[不可见窗口丢失刷新唤醒的修复](https://github.com/longbridge/gpui-fast/pull/268)，会在重新显示窗口或收到输入时恢复延迟的帧请求。后端在[绘制回调前](https://github.com/longbridge/gpui-fast/blob/v0.1.24/crates/gpui_platform_windows/src/events.rs#L1513-L1558)调用 [ValidateRect](https://github.com/longbridge/gpui-fast/blob/v0.1.24/crates/gpui_platform_windows/src/fast/frame_schedule.rs#L432-L438)，已覆盖此前从 [GPUI #757](https://github.com/zed-industries/gpui/pull/757) 回移的改动。构建直接使用锁定的 crates.io 包。UI013 继续禁止工作区重定向依赖来源。

先用 `cargo fetch --locked` 备齐离线依赖。[Release 构建入口](scripts/release_build.py)逐个构建 GPUI 程序，将 Kit、Fast 核心、平台、Windows 和 D3D11 包与锁文件、[审核登记](crates/ui-lint/src/registry.json)和本地缓存核对。构建前后校验解包源码，按 Cargo 实际产物核对包标识、编译入口、Kit 后端特性和 Windows 清单特性。Kit 使用的 `gpui-pre-macros` 仅提供过程宏。

本机主程序用 `python -X utf8 scripts/daily_install.py --build` 交付。复用预构建程序时仍须核对当前审批策略、源码与锁文件、签名回执和 EXE 的只读 `.lpui` 节。旧后端的产物需按新策略重新构建。已发行的签名原件保留在原批次中。

### 审核规则和签署产物

普通页面修改无需审批文件。变更检查器、共享组件、令牌、CI 或受保护发布入口时，先由维护者按[受保护文件清单](crates/ui-lint/build/review.json)和[验证器](crates/ui-lint/driver/Trust.ps1)中的固定检查器范围审查差异。单独运行 `scripts/Review-UiPolicy.ps1` 只显示待审核摘要。持有审批密钥的维护者核对后显式传入 `-ApproveDigest <已审核摘要>`，提交对应的 `crates/ui-lint/ui.policy` 和完整变更。安装过的验证器及基线分支拒绝较旧的审批序号和同号不同内容的审批。变更后重新运行 `Prepare.ps1`，重建 Release 检查器并刷新本地可信副本。构建、提交、SDK 和 CI 均不自动批准变更。审批密钥或发布身份轮换时需要重新分发可信公钥及签名策略，保留已发布批次。

[Windows CNG](https://learn.microsoft.com/en-us/windows/win32/api/ncrypt/nf-ncrypt-ncryptsignhash) 分别保存 `LesPortal.UI.Review.v1` 审批密钥和 `LesPortal.UI.Builder.v1` 构建密钥。新开发环境只需运行 `Prepare.ps1` 建立本机开发身份。独立发行 SDK、官方插件及正式 Windows 包要求审批指定的发布公钥。本机保存的密钥不随仓库分发。同一 Windows 账户下运行的代码可能调用该账户的密钥，维护者应隔离不受信任的构建和审批环境。

构建后保留 EXE 和同目录下的 `.lesportal-ui/<SHA-256>.json`。第 4 版签名证明与 EXE 只读 `.lpui` 记录同时核验。旧版回执需要重新构建。不同工作区的同名程序使用各自的输出目录。普通插件在原构建账户打包，独立工程见[打包指南](sdk/skills/lesportal-plugin-dev/references/packaging.md)。

### 远端合并条件

受保护的基线需要先包含两份工作流、受审公钥及策略。在同一 `main` 提交上完成 `UI standards` 和 `Reviewed UI policy` 两个工作流后，运行 `scripts/Enable-UiGate.ps1` 预检。管理员确认预览后用 `-Enable` 创建要求 GitHub Actions 来源的 `ui-lint` 和 `lesportal/ui-policy` [必需检查](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/about-protected-branches#require-status-checks-before-merging)。缺少基线文件、成功状态或应用身份时停止。脚本不会推送源码、替换已有规则或批准变更。

## 一键发布

### GitHub Actions 云端编译

维护者先单独提交需要升版的 Cargo 清单、锁文件和插件清单，核对公开的 `main` 和本机签署工作区拥有相同的 Git 文件树。可以用一份无开发历史的源码快照，提交编号可以不同。运行[云端交付脚本](scripts/cloud_release.py)需要已登录的 GitHub CLI、按[审核规则](#审核规则和签署产物)安装并更新的本机校验器、目录签署工具和已审查的发行材料。脚本不会上传工作区或代为提交、推送。

| 目的 | 在签署端运行 |
| --- | --- |
| 只编译主程序、SDK 和翻译插件，返回任务链接 | `python -X utf8 scripts/cloud_release.py --dispatch-only --plugin translation` |
| 续接指定任务，验签后投放到已配置的日常目录 | `python -X utf8 scripts/cloud_release.py --run <任务编号> --daily --plugin translation` |
| 云端编译、核验全部官方程序并在本机制作候选发行包 | `python -X utf8 scripts/cloud_release.py --prepare --no-deploy` |
| 明确发布已审查的正式批次 | `python -X utf8 scripts/cloud_release.py --run <任务编号> --publish --no-deploy` |

不带投放或发行选项时只核验并加签临时候选文件。日常模式可重复指定 `--plugin`，省略时只投放主程序。正式批次还要通过同一提交的 UI、策略和五类独立模板检查。版本或校验工具不匹配时停止，不会转为本机编译。

[Windows 工作流](.github/workflows/cloud-build.yml)手动触发，按锁定版本还原依赖，核验[固定发行包中的第三方材料](scripts/cloud_materials.py)，生成 EXE、原始签名回执和任务标识。候选附件保留 3 天。独立任务生成 [GitHub 构建证明](https://docs.github.com/en/actions/concepts/security/artifact-attestations)。本机核对仓库、工作流、提交、托管环境、每份回执及程序的只读标记，再为每份原始回执追加发布者签名。主程序和插件目录继续用原有 Ed25519 密钥签署。工作流不持有发布私钥，也不创建 Release。

在空目录还原打包材料可使用 `python -X utf8 scripts/cloud_materials.py --output target/cloud-materials`，离线时加 `--archive <0.2.1完整包>`。生成的 `THIRD-PARTY` 和 `media` 分别提供许可和截图资源。最终分包仍使用签署端已审查的材料目录，依赖或资源变化时须重新审核。

### 本机发布工具

在发布机的仓库根目录执行[统一发布脚本](scripts/release.py)。正式发布 Windows 主程序、开发包和有新版的官方插件只需一条命令。

```powershell
python -X utf8 scripts/release.py --publish
```

| 用途 | 命令 |
| --- | --- |
| 只读预览，查看下一版和待发插件 | `python -X utf8 scripts/release.py` |
| 在本机升版、构建和校验，暂不上架 | `python -X utf8 scripts/release.py --prepare` |
| 制作独立候选批次，不改动已安装程序和用户数据 | `python -X utf8 scripts/release.py --prepare --no-deploy` |
| 只发布有新版的官方插件，主程序版本不变 | `python -X utf8 scripts/release.py --publish --plugins-only` |
| 复核线上签名目录和匿名下载链接 | `python -X utf8 scripts/release.py --check` |

候选批次仍会升版、签署和校验，并在批次目录保留公开主程序的构建证明。加上 `--no-deploy` 后，本次执行不会停止或重启桌面程序、构建自用主程序、同步安装目录、投放插件或读取本机升级回执。复核候选批次时也要带上这个选项。它只控制本机部署，`--publish --no-deploy` 仍会对外发布。

### 版本与说明

新批次默认递增主程序版本末位，例如 0.1.5 → 0.1.6。已升版的工作区沿用待发版本。需要跨版本时可加 `--version 0.2.0`。首次准备时可加 `--notes "本版更新说明"`，内容会写入主程序签名目录和发行页。准备或发布时会同步 `crates/host/Cargo.toml` 和 `Cargo.lock`，请在本地评审并提交这两处变更。脚本不执行 Git 提交或推送开发主干。

### 插件与 SDK

插件按各自 Cargo 版本和[发布配置](scripts/official-plugins.json)选择，插件有改动时请先更新版本、清单和说明。脚本优先复用已签名的同版 ZIP，缺少新包时才构建。未升级插件沿用线上签名目录中的原包，完整包带齐全部可发行插件。独立 SDK 内容未变时沿用原修订。发布顺序为 Windows 最新正式版、主程序更新目录、插件增量和完整插件目录。仅发布插件时会用线上同版主程序检查兼容性。

### 本机环境

需要已登录的 GitHub CLI、Git、Windows x64 Python 3.11、MSVC x64、已缓存的 Rust 依赖、发行机签名密钥和[发行材料](#制作-windows-发行包)。预览和准备均会读取 GitHub。缺少签名工具时可用 `--prepare` 先构建。`--notices` 可指定审查过的第三方材料，`--media` 可指定截图插件材料。构建时自动加载 MSVC。启用[日常免安装版交付](#日常免安装版交付)后，先保存并核验批次，再同步公开主程序和签名插件，只有替换主程序时才退出对应实例。未启用时沿用自用 Release 同步流程。仅自动恢复运行中的 Host 时用到可选的 [psutil](https://pypi.org/project/psutil/) 读取工作目录和启动参数。

### 断线续传

保留 `target/release-batches/` 下的批次目录，原命令重试即可。脚本先对照源码、签名、文件摘要和已有附件，再补传缺少的文件。已发布且输入未变的批次不会重复升版。若仅公开链接核验失败，先用 `--check` 确认更新目录是否已同步。需要逐步排查时参阅下方的分包与发布命令。

## 官方插件发布

本节供项目维护者使用。开发第三方插件请直接使用[独立 SDK](sdk/README.md)。官方插件采用同一插件契约。打包器从 `plugins/*/package/manifest.json` 发现正式插件，按[发布配置](scripts/official-plugins.json)排除暂缓和已停止独立发行的项目。`retiredAfterHost` 指定保留旧目录项的最后一个主程序版本。在主程序仍为 0.1.4 时单发插件，在线目录继续保留浏览器操作和独立 AI 插件。一键发布更高版本主程序后，两项从在线目录移除，原批次和历史下载保留。新插件同步登记工作区成员、实际版本、发布者和许可证，版本说明按 `pluginId@版本` 填写。发布前更新审查过的依赖许可材料。

翻译从 0.5.30 起统一使用[插件清单](plugins/translation/package/manifest.json)。[官方分包脚本](scripts/official_plugins.py)核对公开来源和新增来源特性，使用 `--build` 时仍开启 `public-release`。普通构建和正式发行的五个来源相同。[来源设置与旧版升级](plugins/translation/README.md#来源设置与旧版升级)

在加载了 MSVC x64 的 PowerShell 中使用 Windows Python 3.11 和离线 Cargo 缓存。`--tag` 每批使用新的 `plugins-日期.序号`，可重复传入 `--plugin` 指定插件文件夹名。省略时为所有可发行插件制包。截图需要[识别和显示器工具材料](plugins/screenshot/README.md)，`--media` 指向含 `media-index.json` 的目录。下例仅制作翻译包，请替换批次和本地路径。

```powershell
$batch = 'plugins-2026.12.15.2'
python -X utf8 scripts/official_plugins.py --build --tag $batch --plugin translation --notices target/legal/THIRD-PARTY
python -X utf8 scripts/publish_official.py --check "target/official-releases/$batch"
```

已有同一份源码构建的 Release 插件、SDK 与 `lesportal-catalog-signer.exe` 时，可用 `--bin <Release目录>` 代替 `--build`。包含翻译时请提供以 `public-release` 构建的翻译程序。核验翻译包需要支持 `translation.sources.public.v1` 和 `translation.sources.extra.v1` 的 Host，以及目录签名工具，默认读取 `target/m4-build/cargo/x86_64-pc-windows-msvc/release`。Host 在临时目录验证签名、插件身份、预装记录和默认停用状态，不改本机插件库。普通构建、打包和核验都不会对外发布。

按批次发布新增或升版的插件。Windows 0.1.2 通过 `--reuse-unpublished target/official-releases/plugins-2026.12.15.1` 复用未发布的七款插件 ZIP，再加入翻译包并签署完整目录。仅在合并未发布的批次时使用此参数。本机核验、GitHub 上传与 Windows 随包分发共用同一批已核验文件。请勿以同版本重新生成内容不同的 ZIP。

正式发布使用已登录的 GitHub CLI。确认本地内容后再执行下列命令。每批上传到独立的 [GitHub Release](https://github.com/LesilyMaple/LesPortal/releases)，Latest 留给 Windows 稳定版。脚本核对远端附件摘要后更新完整签名目录。发布中断后用同一份已签名目录重试。`--fetch` 将已发布的完整目录和插件包下载到新目录，供 Windows 打包使用。

```powershell
python -X utf8 scripts/publish_official.py --publish "target/official-releases/$batch"
python -X utf8 scripts/publish_official.py --fetch target/official-snapshot
```

发行标签指向独立的 `official-plugins` 分发分支，不推送开发主干。该分支维护 `README.md`、`LICENSE`、插件签名目录 `catalog-v1.json` 和主程序签名清单 `host-v2.json`，历史 `host-v1.json` 原样保留，新客户端只读 v2。每个插件批次有自己的目录附件。插件签名目录用于制作离线随附包和兼容旧版 Host。当前 Host 直接按 GitHub Releases 中各插件 ZIP 的版本检查更新。

目录私钥使用发布机当前用户的 Windows DPAPI 加密，存放在 `%LOCALAPPDATA%\LesPortalPublisher\catalog-key.dpapi`。保留受保护的签名环境，切勿提交私钥、将其放入发行包或在重打时重新生成密钥。Host 仅内置 `crates/host/catalog-key.bin` 公钥。换钥需同步更新 Host 的信任配置。目录签名与 Windows 程序代码签名分别管理。

## 制作 Windows 发行包

在已加载 MSVC x64 的终端中使用 Windows x64 Python 3.11。准备好离线 Cargo 缓存和 Rust 标准库版权资料。先[生成独立 SDK](#单独发行插件-sdk)，保留 ZIP 和同名 `.zip.sha256`。将已复核的第三方材料放在 `target\legal\THIRD-PARTY`。按当前锁文件和 Windows 依赖图核对 Fast 0.1.24 在内的依赖，材料包括 `cargo-packages.json`、`licenses` 和 `source`。

```powershell
python -X utf8 scripts/package_windows.py --build --notices target/legal/THIRD-PARTY --sdk-zip target/sdk-releases/LesPortal-Plugin-SDK-0.1.0-win-x64.zip --plugins target/official-snapshot --published-at 2026-12-18
```

[Windows 打包脚本](scripts/package_windows.py)的 `--build` 构建目录签名工具和开启 `public-release` 的公开版 Host。脚本核对 SDK 摘要，按 Host 依赖和 `Cargo.lock` 筛选第三方材料。依赖版本变化时请先更新审查记录。若用 `--host <lesportal-host.exe路径>` 替换 `--build`，请提供同一份源码构建、已映射本机路径且已开启 `public-release` 的 Release Host，并备好上文所述的签名工具。

上例使用[官方插件发布](#官方插件发布)中 `--fetch` 取得的完整签名快照和独立 SDK 的默认文件名。使用带修订号的 ZIP 时，将路径替换为实际输出，发行日期也应随批次调整。`--plugins` 需指向包含全部可发行插件的签名目录。如旧快照还含浏览器操作或独立 AI 插件，脚本会在校验后排除这些包并重新签署随附目录，原快照保持不变。完整 ZIP 包含已核验的随附目录，用户数据库和位置标记均不入包。`--published-at` 指定发行日期，`--notes` 可指定签名目录和发行页共用的更新说明。

默认输出到 `target/windows-releases/<版本>/`。五个发行附件为完整 ZIP、主程序更新 ZIP、独立 SDK ZIP、`host-v2.json` 和 `SHA256SUMS.txt`。`RELEASE.md` 用作发行页正文。主程序签名清单只登记更新 ZIP。打包时调用同版 Host 的 `--verify-host-update` 核验签名、版本、包名、大小、摘要和解包内容。

打包后可离线复核整套文件。重打候选包请用 `--output <新目录>`。正式更新必须递增 [Host 的 package.version](crates/host/Cargo.toml) 三段数字版本。

```powershell
$version = (Get-Content crates/host/Cargo.toml | Select-String '^version = "([^"]+)"').Matches[0].Groups[1].Value
python -X utf8 scripts/publish_windows.py --check "target/windows-releases/$version"
```

确认对外发布后才使用已登录的 GitHub CLI 执行下列命令。[发布脚本](scripts/publish_windows.py)为 `windows-<版本>` 创建草稿，核对分发提交、发行说明和五个附件的大小及 SHA-256，发布为稳定版 Latest。回读成功后再更新独立分支中的 `host-v2.json`。中断时用相同发行目录重试，请勿替换已发布的同版本文件。

```powershell
python -X utf8 scripts/publish_windows.py --publish "target/windows-releases/$version"
```

## Release 便携包与预装清单

以下为单独制作自定义便携包的旧入口。正式完整 ZIP 使用上方签名目录流程。

在 [预装清单](scripts/portable-plugins.json) 中选择随包发布的插件。路径相对于清单所在的目录。`enabled` 决定解压后该插件是否已启用。例如，预装并启用「音量混音器」可写成

```json
{
  "plugins": [
    { "manifest": "../plugins/volume/package/manifest.json", "enabled": true }
  ]
}
```

已有完整插件 ZIP 时，可将 `manifest` 替换为 `package` 并填写 ZIP 的相对路径。两种来源都经过 Host 插件包校验和安装登记。下方命令会将项目的 `LICENSE` 放入便携 ZIP 根目录。空清单 `{"plugins":[]}` 生成空白平台，解压后只有 `lesportal-host.exe` 和 `LICENSE`。预装清单仅设置包的启用状态，系统通知默认关闭。

在已加载 x64 MSVC 环境的仓库根目录执行下列命令。构建沿用项目固定的工具链并读取离线依赖缓存，打包脚本还使用 Python 3。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\Package-Portable.ps1 -Milestone M4 -Build
```

脚本打印本次发行目录和 SHA-256。取该目录中的 `LesPortal-M4-win-x64.zip`，解压到新的可写目录。从托盘完全退出此前运行的 Host，再打开解压得到的 `lesportal-host.exe`。有预装插件时，打包脚本会为选中的插件生成全新的安装数据库，并将受管插件及初始化所需内容加入 ZIP。

## 日常免安装版交付

维护者可将工作区外的一份公开免安装版用于日常开发。先备份实际数据目录。工作区根目录的本机文件 `.lesportal-daily.json` 记录 `program`（程序目录绝对路径）、`version` 和 `sha256`（已核验的主程序摘要），不提交。用同一发行的签名目录和更新 ZIP 核对初始文件。日常交付保留应用内更新，使用实际选中的数据目录。

| 目的 | 在仓库根目录执行 |
| --- | --- |
| 回读程序、离线目录和插件安装记录 | `python -X utf8 scripts/daily_install.py --check` |
| 构建公开 Release，验证后按摘要更新本机，保留原启停状态 | `python -X utf8 scripts/daily_install.py --build` |
| 升版、签署并热投放音量插件 | `python -X utf8 scripts/daily_install.py --plugin volume` |
| 同时交付主程序和受影响的多个插件 | `python -X utf8 scripts/daily_install.py --build --plugin script-actions --plugin translation` |
| 应用内升级后重新核对已安装的主程序 | `python -X utf8 scripts/daily_install.py --record-update <同版主程序更新ZIP路径>`，旁边放同批 `host-v2.json` |

以上命令不上传。主程序使用 `public-release`，部署前在程序目录旁的 `LesPortal-Backups\previous-*` 下备份旧程序和平台数据库，日常投放锁位于 `App/Runtime/`，发生替换故障时尝试恢复程序。插件业务数据需要另行备份。涉及数据结构的改动先在隔离副本核对。插件交付会修改指定包的清单、Cargo 版本和锁文件，按[官方插件发布](#官方插件发布)要求审查版本差异，保留签名原包供正式发布复用。完整原件保存在工作区 `target/official-releases/snapshot-*/`，可用 `--snapshot <完整签名目录>` 重试同步与投放。

日常替换前程序已运行时，脚本用 `--background` 恢复到托盘，不显示主窗。双击程序或点击托盘可以打开主窗。原来已退出则保持关闭。开启[高权限窗口兼容](#高权限窗口兼容)时也会自动投放并恢复到托盘。若 Windows 请求管理员授权，由用户确认。回滚到不支持后台启动的旧版时需手动打开。

## Release 插件自动升级

本机日常交付只更新 Release。公开版收件箱为[实际资料库](#下载与数据位置)下的 `Updates/`，自用版仍用 `plugin-updates/release/`。Host 运行时扫描该目录，只为已安装的插件接收更高的正式版本。关闭时投放的 ZIP 在下次启动时处理。同一份 ZIP 按 SHA-256 去重，改名或重启不会重复处理。

升级提交后，Host 仅清理确认不再使用且无需回退的受管旧程序。公开版会回收已提交且核实可清理的受管安装包，保留签名索引、用户外部原件和插件各代数据。详见[清理边界](docs/05_安全与隐私/安全与数据.md#插件升级后的清理)。

需要离线清理时，请先完成在途更新，从托盘退出并完整备份当前资料库。在已有资料库的公开 Release 程序目录运行 `.\LesPortal.exe --cleanup-upgraded-plugins`，命令只处理该程序当前选择的库，不启动插件。

启用日常免安装版交付时，投放脚本只接收工作区内与 `App/Bundled/catalog-v1.json` 匹配的签名原包。未启用时，仓库内的正式打包器仍可向已开启的自用 Release 更新目录投放。可单独执行 `python -X utf8 scripts/publish-local-plugin.py <插件.zip>`。交付后核对实际库内的安装版本、内容哈希、启用状态和 公开版 `App/Runtime/plugin-updates.log` 的完成回执。[打包插件](#打包插件)

## Debug 便携版与插件热升级

[桌面同步脚本](scripts/Update-Desktop.ps1) 在已配置的工作区调用日常免安装版交付流程。独立 Debug 脚本仅同步 Debug 入口，不改日常程序及快捷方式。Debug 和 Release 的 Host 都使用 Release 优化构建，程序根据入口文件名选择运行模式。

从托盘完全退出当前 LesPortal，再从同一 MSVC 环境执行

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\Start-DebugPortable.ps1
```

首次运行会准备并打开完整的插件管理平台。以后也可以双击 `target\debug-portable\lesportal-debug.exe`。保留这个文件名，Host 据此选择 Debug 模式。更改 Host 源码后，退出 Host 并给启动脚本加 `-Build` 即可更新。Debug 将安装记录和设置存入同目录的 `profile\`，启动和运行期间只扫描旁边的 `plugin-updates\`。切换 Release 与 Debug 时均需先从托盘退出，以释放全局快捷键和轮盘。单 EXE 调试继续使用 `lesportal-host.exe --dev-plugin <示例.exe>`。

需要向 Debug 投放开发包时，在仓库根目录执行以下命令（Python 3.11 或更高版本）。首次使用时，在 Debug 的「插件管理」手动导入生成的 ZIP。

```powershell
python scripts/package-dev-plugin.py plugins/volume
```

将 `plugins/volume` 换成正在开发的插件目录。工具同时更新开发包清单与插件握手版本，数值补丁号递增后加上 `+dev`，正式清单保持原版本。生成完毕的 ZIP 会直接出现在 Debug 的更新目录。若移动了便携目录，可加 `--portable <新的Debug目录>`。[截图插件打包所需资源](plugins/screenshot/README.md#构建与资源来源)

Debug 也会自动升级已安装插件，并接受开发包。队列等待文件写入完成、在途动作结束和候选健康检查。可从 Debug 安装记录核对版本及启用状态。损坏包保留在投放目录，失败步骤见 `profile\data\platform\debug-plugin-updates.log`，恢复状态见插件详情。

## 单独发行插件 SDK

以下命令供维护者从仓库生成开发包。开发插件只需解压成品，按 [SDK 指南](sdk/README.md)准备编译环境。

SDK 0.1.0 的窗口模板使用 GPUI Kit 1.0.0 与 GPUI Fast 0.1.24，保留 R18 起执行的十层检查。编译器与包装器在准备后成对签名，第 4 版构建证明记录两者的摘要。请按[迁移说明](sdk/skills/lesportal-plugin-dev/references/quickstart.md#从旧模板升级)创建同类工程并重新构建。独立开发可查阅随包的[组件与布局](sdk/skills/lesportal-plugin-dev/references/ui.md)、[平台 AI](sdk/README.md#使用平台-ai-服务)和[动作图标](sdk/skills/lesportal-plugin-dev/references/actions.md#动作图标)指南。更新 Kit 时，用 `lesportal-sdk icons` 核对离线目录，保留已使用的图标 ID，同步中文名称、分类和搜索词。

在加载了 MSVC x64 的终端进入仓库根目录。准备好 [Rust 工具链](rust-toolchain.toml)、工作区离线 Cargo 缓存及 Python 3.11。打包时读取锁定的 Cargo 元数据、SDK 依赖的许可文件与 Rust 标准库版权资料。

```powershell
python -X utf8 scripts/package_sdk.py --build
```

此命令仅构建 Release SDK。在 `target/sdk-releases/` 生成 `LesPortal-Plugin-SDK-<版本>-win-x64.zip` 和同名 `.zip.sha256`。重复分包时加 `--output <新的ZIP路径>`，保留先前产物。若使用当前源码已构建且已映射本机路径的 Release SDK，可用 `--sdk <lesportal-sdk.exe路径>` 替换 `--build`。对外发布前按[验收清单](sdk/skills/lesportal-plugin-dev/references/packaging.md#用户验收与交付记录)记录实际结果，连同校验值一起发布。

便携版分包时也可在 `Package-Portable.ps1 -Milestone M4 -Build` 后加 `-IncludeSdk`。脚本复用同一开发包内容，保留按里程碑命名的独立 SDK ZIP 和独立示例。以脚本输出的发行目录为准，后续分包可从 `LesPortal-M4-latest.json` 的 `directory` 定位最新一批。

## 打包插件

以下以剪贴板历史为例，使用[构建 Host 时生成的 SDK](#从源码构建-host) 将插件打成可导入的 ZIP。在仓库根目录执行，输出文件名须尚未被占用。

```powershell
$pluginName = 'clipboard'
$releaseDir = '.\target\m4-build\cargo\x86_64-pc-windows-msvc\release'
$manifest = ".\plugins\$pluginName\package\manifest.json"
$version = (Get-Content -LiteralPath $manifest -Encoding UTF8 -Raw | ConvertFrom-Json).version
cargo +1.100.1-x86_64-pc-windows-msvc build --release --locked --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p "lesportal-$pluginName"
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\Package-Plugin.ps1 -Manifest $manifest -Executable "$releaseDir\lesportal-$pluginName.exe" -OutputZip ".\target\$pluginName-releases\$version\LesPortal-$pluginName-$version-win-x64.zip" -Sdk "$releaseDir\lesportal-sdk.exe"
```

将 `$pluginName` 改为 `script-actions`、`volume` 或 `window-topmost` 可打包相应插件。窗口置顶需要配套 Host 支持前台窗口层级操作。[窗口置顶使用说明](plugins/window-topmost/README.md)

本地命令打包的翻译插件与正式版采用相同的来源设置。制作带签名目录的发行包请按[官方插件发布](#官方插件发布)操作。

截图插件按功能阶段打包，OCR 和录屏还需额外资源。[截图插件构建与资源来源](plugins/screenshot/README.md#构建与资源来源)

## 开发文档

- 了解系统或查找源码，见[架构图与文件索引](PROJECT_STRUCTURE.md)和[开发任务导航](PROJECT_STRUCTURE.md#tasks)。
- 核对功能、工程约束和验收要求，查[现行专题](docs/README.md)。开发插件可直接从 [SDK 指南](sdk/README.md)开始。
- 追溯旧版本的设计与验证结论，查[历史归档](archive/README.md)。

## 许可证

LesPortal 自有代码采用 MIT 许可证，署名为 `2026 LesPortal contributors`。随附的第三方组件、模型、图标及已有独立署名的代码各自保留原许可证和版权声明。[项目许可证](LICENSE) · [第三方依赖与发行范围](docs/05_安全与隐私/安全与数据.md#发布前需要的依据)
