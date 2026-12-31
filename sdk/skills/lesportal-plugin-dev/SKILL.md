---
name: lesportal-plugin-dev
description: 用 LesPortal 官方 Windows x64 SDK 创建、修改、排查或评审 Rust 插件，处理 manifest.json、动作图标、命令面板动作、轮盘、快捷键、GPUI 独立窗口、后台服务、平台 AI 能力、插件升级和可导入 ZIP 交付。适用于用户只描述想做的 LesPortal 小工具、没有 Host 源码的情况。
---

# LesPortal 插件开发

先判断用户要新建、改已有插件、查错，还是只要评审。只评审时列出具体位置、用户影响和修复建议。用户说“用 AI 写插件”时，只有插件运行时确实需要调用模型才使用 `ai` 模板。

## 从需求选起点

先从现有清单和工程确认插件身份、输入来源、预期输出、是否需要窗口或常驻。只问会改变实现且无法从现有材料确定的问题。普通用户可以用自然语言说明想让哪个动作在哪个入口生效。

| 用户想做的事 | 起点 | 必读资料 |
| --- | --- | --- |
| 转换文本、计算、执行单个操作 | `minimal` | [动作与输入](references/actions.md) |
| 演示多动作、设置或能力查询 | `action` | [动作图标](references/actions.md#动作图标)、[能力](references/capabilities.md) |
| 独立窗口、搜索或预览 | `window` | [窗口与组件](references/ui.md) |
| 持续采集、定时工作或提供服务 | `background` | [运行与升级](references/lifecycle.md) |
| 调用平台模型、流式响应或取消生成 | `ai` | [能力](references/capabilities.md) |

混合需求选择主模板再补所需能力。窗口模板自管会话，合并前先看窗口和能力两节。复用已有插件时保留原工程、稳定 ID 和用户数据，只引入实际需要的功能。官方插件在 Host 中的专用页面仅供对应插件使用。例如 `clipboard.settings.v1` 只用于剪贴板历史的设置页，v2 消息仅保留协议兼容，第三方插件请使用清单设置或自有窗口。

按[输入和输出](references/actions.md#输入和输出)声明动作参数与敏感范围。Host 据此决定是否提供参数表单和保存入口。无参数动作无需为显示入口添加占位字段。

开发或升级 `window` 工程时，沿用模板的 GPUI Kit 依赖、Fast 后端和共享窗口入口。按[异步开窗](references/ui.md#异步开窗)等待创建结果，复核请求是否仍有效，再交接焦点。检查连续触发、取消、超时和打开失败时的窗口与动作回执。无窗口模板无需引入 GPUI。

按[窗口内反馈](references/ui.md#窗口内反馈)区分字段校验、阶段进度、部分完成和持续风险。重试只处理尚未完成的步骤。窗口不可用时仍要按实际结果结束执行，避免重复发送系统通知。

按钮、开关和复选框用 `lesportal_ui::design::Disableable` 同步禁用状态和鼠标指针。单选项、选项卡和滑块的对应入口见[列表与状态](references/ui.md#列表与状态)。

排查窗口尺寸跳变时，按[运行时布局诊断](references/ui.md#运行时布局诊断)核对 UI018 固定码和插件会话的诊断协商。

作者通过 GitHub Releases 分发更新时，在清单中[声明更新源](references/manifest.md#声明更新源)，按[发布约定](references/packaging.md#通过-github-releases-分发更新)核对 ZIP 文件名中的插件 ID、正式版本号及附件摘要。多个插件可共用仓库和发布批次，各自独立升版。只填写作者确认的公开仓库，未提供仓库就省略。用户可以在插件管理中单独指定或覆盖更新源。

任何模板产生多个公开动作时，先用 `lesportal-sdk icons <关键词>` 查目录，为每个动作在 `extensions["lesportal.actionIcons"]` 中指定易区分的默认图标。删改动作时同步映射并检查 `check` 的提示。Host 提供用户改图入口，普通插件无需自建选择器。插件自己管理的条目需要选图时，复用[独立窗口图标选择器](references/ui.md#在独立窗口选择图标)。

清单只写图标 ID。Host 按图标用途自动配色，列表用圆角方底，轮盘用圆底。用户可以分别覆盖图形、图标色和背景色。独立窗口使用 `IconPicker::new_styled`，从 `appearance()` 保存本层设置，交给 `IconView::styled` 显示。保留主题切换和用户只改配色的情况。将选择器放进弹窗时，按[选图草稿与关闭](references/ui.md#选图草稿与关闭)处理 Esc 和保存期间的输入。

## 实施与交付

独立窗口在[创建时确定首帧内容与位置](references/ui.md#异步开窗)。按指针所在屏幕布局时使用 `lesportal_ui::pointer_window_options`。`CapturePopupMask` 专用于系统遮蔽不可用时的新截图浮层，普通窗口沿用模板的开窗流程。预先测量多选列表行高时，用 `design::order_badge_width` 扣除实际序号列宽。

所有模板都要保留构建检查。新增、修改或评审窗口前先读[正式 UI 稳定基线](references/ui.md#正式稳定基线)，按控件用途选择共享入口。编辑后需回到原行时，按[列表焦点指引](references/ui.md#列表与状态)绑定焦点句柄。需要整体缩放的弹窗按[共享动效指引](references/ui.md#选择共享入口)同步外框与内容。遇到能力缺口，说明所需能力和可复用的组件，不在插件内另写一套样式。

1. 按[快速开始](references/quickstart.md)定位 SDK 与编译环境。随包 Skill 的上两级目录是 SDK 根目录。若 Skill 已被单独复制，优先使用用户给出的 SDK 目录，再看当前工程旁的开发包。缺少可信的 CLI 或脚本时说明缺什么和如何补齐。读取 `--version` 与目标 Host API，避免混用不同发行包的程序、脚本和模板。
2. 新建时用 `lesportal-sdk new` 创建独立工程。按[清单](references/manifest.md)和[动作](references/actions.md)同步修改清单、中文资源、Rust 处理和合成输入。替换示例身份、名称和发布信息。未确定发布者或许可证时询问作者，不代其选择许可。删除不用的演示动作、权限、密钥项、后台服务和依赖。
3. 按[权限与诊断](references/security.md)处理用户数据。只向外部工具提供必要源码、合成数据和脱敏信息。数据目录由 Host 注入。升级先读[运行与升级](references/lifecycle.md)，保留兼容的动作、设置和存储格式。
4. 五种模板都用 `lesportal-sdk ui-check <工程目录>` 检查源码。旧工程先按[迁移说明](references/ui.md#升级已有工程)同步规则和构建配置。新增业务包逐个登记并接入检查，依赖和生成代码遵循[检查规则](references/ui.md#检查插件源码)。首次构建和规则升级后，在工程根目录[准备 UI 编译检查器](references/quickstart.md#准备-ui-编译检查器)，保留 `.cargo/lesportal-ui-tools.txt` 和本机生成的编译器与包装器，再编译 Release，检查本次构建展开后的实际调用。首次构建允许 Cargo 精简锁文件。
5. 使用同一 Windows 构建账户，按[打包与验收](references/packaging.md)核对工程源码、EXE 及同目录的第 4 版签名证明 `.lesportal-ui/<SHA-256>.json`。任何清单或源码改动都要重编。`package` 输出目录，`Package-Plugin.ps1` 生成 ZIP。缺少源码时仅能检查清单，说明打包受阻的原因。缺少回执或指纹不匹配时，从对应源码重新编译，禁止手写回执或复用旧 EXE 冒充本次产物。
6. 模拟会启动真实插件进程。遵守当前工作区的执行和测试约定。只在允许时运行模拟与实机验证，区分已通过、失败和未执行。给出源码路径、插件 ID、版本、权限及用途、ZIP 位置与 SHA-256、用户导入步骤和待验证项。首次安装需要用户选包。不得将生成 ZIP 视为授权安装、写入正式更新目录或对外发布。
