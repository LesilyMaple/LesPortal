# 文档导航

从[当前状态](NOW.md)进入本轮工作。若已知道需求 ID，在[生效阶段数据](09_需求追踪/MVP需求阶段映射.json)中定位 `effective_requirements` 的记录，按 `document` 跳到对应主题。

| 任务 | 入口 |
| --- | --- |
| 迁移或验收音量混音器，排查切换输出设备后的会话控制 | [安装与实机验收](plugins/volume/README.md)、[Core Audio 设备与会话](plugins/volume/src/audio.rs)、[浮窗与前台交接](plugins/volume/src/window.rs) |
| 编写、运行、分享或排查脚本动作 | [安装和使用](plugins/script-actions/README.md)、[导入预览和导出窗口](plugins/script-actions/src/ui/transfer.rs)、[动作包与普通脚本文件](plugins/script-actions/src/exchange.rs)、[静默运行与终端助手](plugins/script-actions/src/runner.rs)、[动作索引与用户授权](crates/host/src/library/runtime/scripts.rs) |
| 迁移或验收浏览器操作，排查原窗口收键 | [八个公开动作与实机验收](plugins/browser/README.md)、[前台按键 SDK](sdk/README.md#向触发时的前台窗口发送组合键)、[前台变化核对](crates/host/src/desktop/foreground/chord.rs)、[按键提交](crates/host/src/desktop/paste/chord.rs) |
| 开发或使用有道查词和 AI 翻译、从命令面板传入原文 | [插件说明与实机验收](plugins/translation/README.md)、[有道查询与解析](plugins/translation/src/youdao.rs)、[面板正文声明](sdk/README.md#用命令面板输入原文)、[AI 翻译提示词](plugins/translation/src/translation.rs) |
| 配置或接入 AI 文本生成服务 | [Host 设置与凭据](crates/host/src/catalog/ai.rs)、[能力调用和授权](crates/host/src/library/runtime/ai.rs)、[官方提供者](plugins/ai-provider/README.md)、[SDK 接入与验收](sdk/README.md#使用平台-ai-服务) |
| 查看日常操作修复顺序和验收方法 | [日常操作问题与修复](07_质量测试与验收/23_日常操作问题与修复.md) |
| 追踪插件窗口为何没有取得键盘焦点 | [用户入口和前台变化](crates/host/src/desktop/foreground.rs)、[Host 窗口确认和诊断](crates/host/src/session/foreground.rs)、[剪贴板、截图与 SDK 的发行及验收](RUNBOOK.md#插件窗口前台交接-2026-12-01) |
| 调整剪贴板历史的图文排版、分类筛选和多选栏 | [虚拟列表与记录行](plugins/clipboard/src/ui/history_row.rs)、[历史窗口布局](plugins/clipboard/src/ui/presentation.rs)、[实机验收](plugins/clipboard/README.md#用户实机验收) |
| 排查命令面板被其他窗口遮挡、唤起后不能输入 | [Windows 唤起入口](crates/host/src/desktop/panel_activation.rs)、[面板激活与置顶](crates/host/src/library_ui/palette/activation.rs)、[本地日志与实机验收](RISKS.md#命令面板的前台与临时置顶待用户验收) |
| 开始协作 | [项目索引](PROJECT_INDEX.md)、[协作约定](AGENTS.md)、[编码输入](AI编码需求输入规则_V2.7.md) |
| 看决策与证据缺口 | [决策](DECISIONS.md)、[风险](RISKS.md)、[运行手册](RUNBOOK.md) |
| 调整 Host 单实例与重复启动唤起 | [启动入口](crates/host/src/main.rs)、[Windows 单实例协调](crates/host/src/single_instance.rs)、[SYS-005 需求](03_需求规格/08_主程序运行与系统集成PRD.md#sys-005--host严格单实例) |
| 调整 Host 和 SDK 窗口标题栏、边界与背景模糊 | [共享开窗入口](crates/ui/src/titlebar.rs)、[窗口材质](crates/ui/src/material.rs)、[窗框裁剪](crates/ui/src/material/frame.rs)、[圆角抗锯齿](crates/ui/src/material/corners.rs)、[高斯效果](crates/ui/src/material/effect.rs)、[主题与参数](04_交互与视觉/04_视觉设计与主题规范.md#整窗磨砂与实色回退) |
| 调整命令面板结果、混音器应用列表和翻译卡片的磨砂底色 | [共享阅读底色与实色回退](crates/ui/src/surface.rs)、[卡片与控件的材质约定](04_交互与视觉/04_视觉设计与主题规范.md#主窗口的卡片与控件) |
| 调整搜索框和表单输入框的描边与焦点 | [共享输入框](crates/ui/src/input.rs)、[圆角和像素覆盖率](crates/ui/src/input/frame.rs)、[主题与组件来源](04_交互与视觉/04_视觉设计与主题规范.md#组件来源与缺口) |
| 接入或调整 Host 与插件窗口的滚动容器 | [公共组件与专用容器适配](crates/ui/src/scroll/container.rs)、[按窗口路由和动画](crates/ui/src/scroll.rs)、[滚轮曲线](crates/ui/src/scroll/curve.rs)、[Windows 步长](crates/ui/src/scroll/wheel_input.rs) |
| 领取 M4 鼠标轮盘，核对 16 个主责与 API-008 | [发行包和复建命令](RUNBOOK.md)、[Win10 顺序验收清单](07_质量测试与验收/21_M4_鼠标轮盘_Win10统一验收.md)、[逐条覆盖与后台证据](07_质量测试与验收/22_M4_需求覆盖与后台验证.md) |
| 调整右键轮盘的材质、轮廓、扇区和文字 | [圆形磨砂与高斯背景](crates/ui/src/material/wheel.rs)、[浮层](crates/host/src/desktop/wheel/overlay.rs)、[像素覆盖率与描边](crates/host/src/desktop/wheel/overlay/raster.rs)、[文字合成](crates/host/src/desktop/wheel/overlay/labels.rs)、[共享透明位图](crates/ui/src/layered_bitmap.rs) |
| 调整轮盘手势配置页、编辑器和槽位联动 | [改版评审与实机验收](04_交互与视觉/09_轮盘手势配置页改版评审.md)、[共用盘图](crates/host/src/library_ui/wheel_board.rs)、[生效总览](crates/host/src/library_ui/wheel_preview.rs)、[编辑器布局](crates/host/src/library_ui/wheel_editor/presentation.rs) |
| 修改 M4 数据、编辑器或真实手势 | [v7 布局与继承](crates/host/src/catalog/wheel.rs)、[统一服务](crates/host/src/library/wheel.rs)、[独立编辑器](crates/host/src/library_ui/wheel_editor.rs)、[Win32 输入与浮层](crates/host/src/desktop/wheel.rs)、[Shell 状态与托盘命中判断](crates/host/src/desktop/wheel/shell.rs)、[几何与可见状态](crates/host/src/desktop/wheel/geometry.rs) |
| 定位桌面和其他应用的短右键送达失败 | [钩子入口](crates/host/src/desktop/wheel/input.rs)、[短按补发](crates/host/src/desktop/wheel/replay.rs)、[接收窗口身份与权限](crates/host/src/desktop/wheel/target.rs)、[本地失败日志](crates/host/src/desktop/wheel/diagnostics.rs)、[送达验收](RISKS.md#短右键的系统分发与定向补发2026-12-02) |
| 定位桌面和其他应用的短右键延迟 | [诊断入口](scripts/Trace-RightClick.cmd)、[实机操作与预期](RISKS.md#桌面右键响应2026-11-24待实机复核)、[短按补发](crates/host/src/desktop/wheel/replay.rs)、[计时记录](crates/host/src/desktop/wheel/timing.rs) |
| 构建并验证 M0 | [PowerShell 验证清单](07_质量测试与验收/07_M0_PowerShell验证.md)、[workspace](Cargo.toml)、[工具链](rust-toolchain.toml) |
| 构建与验收 M1 | [Win10 验证清单](07_质量测试与验收/08_M1_Win10验证.md)、[构建记录](RUNBOOK.md)、[分包脚本](scripts/Package-M1.ps1)、[构建依赖](06_数据隐私与安全/04_M1构建依赖.md) |
| 领取 M3 命令面板、逐条核对 28 个主责与 DS-017 | [Win10 统一清单](07_质量测试与验收/19_M3_命令面板统一验收.md)、[后台记录](07_质量测试与验收/20_M3_Win10后台验证.md)、[当前发行指针](target/m3-packages/LesPortal-M3-latest.json)、[构建与领取](RUNBOOK.md) |
| M3 命名配置、搜索与反馈 | [存储迁移](crates/host/src/catalog/panel.rs)、[调用和本地索引](crates/host/src/library/panel.rs)、[面板及表单](crates/host/src/library_ui/palette.rs)、[桌面入口](crates/host/src/desktop.rs)、[反馈策略](crates/host/src/library_ui/feedback.rs)、[共享主题与简中资源](crates/ui) |
| 领取 M2 完整发行包、统一验收 45 条需求 | [后台验证及待现场项目](07_质量测试与验收/18_M2_完整版本_Win10后台验证记录.md)、[完整交付与操作步骤](07_质量测试与验收/17_M2_完整开发交付与统一验收.md)、[构建命令与包清单](RUNBOOK.md)、[当前发行指针](target/m2-complete-packages/LesPortal-M2-latest.json) |
| M2 导入、依赖、设置和敏感授权 | [ZIP 读取](crates/host/src/catalog/archive.rs)、[目录与加密设置](crates/host/src/catalog/governance.rs)、[依赖评估与导入](crates/host/src/library/governance.rs) |
| M2 任务、诊断、后台运行和桌面入口 | [调度与跨插件调用](crates/host/src/library/runtime.rs)、[历史与结果投递](crates/host/src/catalog/activity.rs)、[权限与退出](crates/host/src/library/activity.rs)、[动作选区读取许可](crates/host/src/library/selection.rs)、[托盘与快捷键](crates/host/src/desktop.rs) |
| 开发、离线打包或模拟插件 | [SDK 手册](sdk/README.md)、[CLI](crates/sdk/src/main.rs)、[三种模板和示例](sdk)、[正式分包](scripts/Package-Portable.ps1) |
| M2 卸载、数据保留与重装 | [Win10 验证清单](07_质量测试与验收/09_M2_卸载与重装_Win10.md)、[构建与分包](RUNBOOK.md)、[打包脚本](scripts/Package-Portable.ps1)、[安装与配置记录](crates/host/src/catalog.rs)、[程序与标准数据目录](crates/host/src/catalog/package_files.rs) |
| M2 在途调用期间停用 | [Win10 验收清单](07_质量测试与验收/11_M2_在途停用_Win10.md)、[插件管理](crates/host/src/library.rs)、[会话收尾](crates/host/src/session.rs)、[构建与分包](RUNBOOK.md) |
| M2 等待卸载时显式强停 | [Win10 验收清单](07_质量测试与验收/13_M2_强停卸载_Win10.md)、[强停确认界面](crates/host/src/library_ui.rs)、[进程终止与退出证据](crates/host/src/session/force_stop.rs)、[重启后的身份核查](crates/host/src/catalog/process_identity.rs) |
| M2 本地安全升级与失败回退 | [第四批 Win10 验收清单](07_质量测试与验收/15_M2_安全升级与回退_Win10.md)、[升级状态与候选会话](crates/host/src/library/upgrade.rs)、[升级日志与回退](crates/host/src/catalog/upgrade.rs)、[升级确认界面](crates/host/src/library_ui/upgrade.rs)、[迁移与发布契约](11_工程契约/04_存储与升级事务.md) |
| 修改离线导入、授权和调用 | [插件库界面](crates/host/src/library_ui.rs)、[管理线程](crates/host/src/library.rs)、[SQLite 目录](crates/host/src/catalog.rs)、[会话主管](crates/host/src/session.rs)、[共享契约](crates/protocol/src/lib.rs)、[示例清单](examples/process-plugin/package/manifest.json) |
| 评审主窗口分区、菜单切换和插件页面 | [主界面交互原型](04_交互与视觉/07_主界面交互原型.html)，可切换插件场景、窗口主题、材质和模拟桌面 |
| 查看插件管理清单、单插件详情与侧栏插件设置 | [管理页改版与实机验收](04_交互与视觉/08_插件管理页改版评审.md)、[设置页导航与资料浮层](crates/host/src/library_ui/plugin_settings_header.rs)、[专属设置](crates/host/src/library_ui/plugin_settings_body.rs)、[动作清单与快捷键](crates/host/src/library_ui/plugin_actions.rs)、[命名配置快捷键](crates/host/src/library_ui/config_shortcuts.rs) |
| 调整按钮内的快捷键录入、焦点与取消行为 | [按钮录入状态](crates/host/src/library_ui/shortcut_recording.rs)、[Windows 组合键处理](crates/host/src/desktop/shortcut_capture.rs) |
| 限定动作的命令面板、轮盘或快捷键入口 | [清单字段](sdk/README.md#声明动作支持的触发入口)、[用户入口偏好](crates/host/src/library/entrypoints.rs)、[候选枚举与入口复核](crates/host/src/library/panel.rs)、[动作详情与实机验收](04_交互与视觉/08_插件管理页改版评审.md#动作触发入口待用户实机验收) |
| 调整雾蓝主题 Token 并同步到离线原型 | [Kit 双主题 JSON](crates/ui/resources/lesportal-pane-theme.json)、[视觉规范与材质参数](04_交互与视觉/04_视觉设计与主题规范.md#lesportal-主题令牌)、[原型同步脚本](scripts/Sync-PrototypeTheme.py) |
| 查看主窗口、命令面板和轮盘的早期布局意图 | [M1 主窗口与入口草图](04_交互与视觉/06_M1主窗口与入口草图.md) |
| 修改 M0 开发模式窗口或进程生命周期 | [Host 入口](crates/host/src/main.rs)、[简体中文窗口](crates/host/src/ui.rs)、[进程主管](crates/host/src/plugin_process.rs)、[独立 Rust 示例](examples/process-plugin/src/main.rs) |
| 查本次变更前的输入 | [五份文本原件和两份数据源](00_文档治理/原始输入_V2.7/README.md) |

## 文档治理

记录产品裁决和范围覆盖。历史原件只供追溯。

- [文档导航与权威来源](00_文档治理/01_文档导航与权威来源.md)
- [文档变更与决策治理](00_文档治理/02_文档变更与决策治理.md)
- [重建来源与待明确事项](00_文档治理/03_重建来源与待明确事项.md)
- [V2.7最终收敛裁决与优先级](00_文档治理/04_V2.7最终收敛裁决与优先级.md)

## 产品定义

定位、首次启动和空平台体验。

- [产品定位与目标用户](01_产品定义/01_产品定位与目标用户.md)
- [首次启动与默认状态](01_产品定义/02_首次启动与默认状态.md)

## 产品架构

单实例 Host、独立插件进程、统一动作与状态归属。

- [产品架构总纲](02_产品架构/00_产品架构总纲.md)
- [核心对象与状态模型](02_产品架构/01_核心对象与状态模型.md)
- [模块职责与协作契约](02_产品架构/02_模块职责与协作契约.md)

## 需求规格

按模块说明界面、动作、生命周期、系统集成和分发。

- [命令面板与搜索系统PRD](03_需求规格/01_命令面板与搜索系统PRD.md)
- [动作与任务系统PRD](03_需求规格/02_动作与任务系统PRD.md)
- [上下文与事件PRD](03_需求规格/03_上下文与事件PRD.md)
- [平台设置中心PRD](03_需求规格/04_平台设置中心PRD.md)
- [插件生命周期PRD](03_需求规格/05_插件生命周期PRD.md)
- [插件安装与管理PRD](03_需求规格/06_插件安装与管理PRD.md)
- [工作空间与规则PRD](03_需求规格/07_工作空间与规则PRD.md)
- [主程序运行与系统集成PRD](03_需求规格/08_主程序运行与系统集成PRD.md)
- [快捷键与触发器PRD](03_需求规格/09_快捷键与触发器PRD.md)
- [通知与诊断PRD](03_需求规格/10_通知与诊断PRD.md)
- [更新与分发PRD](03_需求规格/11_更新与分发PRD.md)

## 交互与视觉

键鼠输入、插件窗口、主题和语言。

- [鼠标轮盘交互规范](04_交互与视觉/01_鼠标轮盘交互规范.md)
- [插件窗口与UI规范](04_交互与视觉/03_插件窗口与UI规范.md)
- [视觉设计与主题规范](04_交互与视觉/04_视觉设计与主题规范.md)
- [国际化与可访问性规范](04_交互与视觉/05_国际化与可访问性规范.md)

## 平台能力与插件

插件开发、契约、能力接口与本地包交付。

- [剪贴板历史 · 便携历史、回贴和用户实机验收](plugins/clipboard/README.md)，[Host 回贴与独立数据目录](sdk/README.md#剪贴板回贴与独立历史目录)

- [插件契约与清单规范](05_平台能力与插件/01_插件契约与清单规范.md)
- [能力接口与提供者](05_平台能力与插件/02_能力接口与提供者.md)
- [插件依赖与兼容契约](05_平台能力与插件/03_插件依赖与兼容契约.md)
- [开发者SDK与插件模板](05_平台能力与插件/04_开发者SDK与插件模板.md)
- [插件打包发布与兼容](05_平台能力与插件/05_插件打包发布与兼容.md)
- [官方预装插件规格](05_平台能力与插件/06_官方预装插件规格.md)
- [独立截图插件 · 离线包、操作与实机验收](plugins/screenshot/README.md)
- [截图插件与 LesTool 的逐项对照](plugins/screenshot/README.md#与-lestool-的逐项对照)

## 数据隐私与安全

数据持久化、权限和发行许可。

- [存储备份与迁移规范](06_数据隐私与安全/01_存储备份与迁移规范.md)
- [信任模型与执行风险](06_数据隐私与安全/02_信任模型与执行风险.md)
- [开源许可证与第三方依赖合规](06_数据隐私与安全/03_开源许可证与第三方依赖合规.md)

## 质量测试与验收

Gate0、AC-01～12、逐条里程碑断言与执行证据。

- [质量策略与验收证据规范](07_质量测试与验收/01_质量策略与验收证据规范.md)
- [Rust_GPUI_Gate0实施验收清单](07_质量测试与验收/04_Rust_GPUI_Gate0实施验收清单.md)
- [V2.7_MVP场景验收](07_质量测试与验收/05_V2.7_MVP场景验收.md)
- [分里程碑验收与需求覆盖](07_质量测试与验收/06_分里程碑验收与需求覆盖.md)

## 实施规划与AI协作

何时实现各能力、如何交接首个调用闭环。

- [最小调用闭环交接](08_实施规划与AI协作/01_最小调用闭环交接.md)
- [MVP与迭代路线图](08_实施规划与AI协作/02_MVP与迭代路线图.md)

## 需求追踪

原始与生效数据分开保存，用需求 ID 追溯来源单元格。

- [MVP需求阶段映射](09_需求追踪/MVP需求阶段映射.json)
- [README](09_需求追踪/README.md)
- [matrix_data](09_需求追踪/matrix_data.json)
- [源表补充记录](09_需求追踪/源表补充记录.json)

## 架构决策记录

TECH 记录批准路线，ENG 记录工程选择与回退。

- [ADR-ENG-001_插件进程与模块边界](10_架构决策记录/ADR-ENG-001_插件进程与模块边界.md)
- [ADR-ENG-002_Manifest与IPC版本契约](10_架构决策记录/ADR-ENG-002_Manifest与IPC版本契约.md)
- [ADR-ENG-003_持久化与安全升级](10_架构决策记录/ADR-ENG-003_持久化与安全升级.md)
- [ADR-ENG-004_工具链锁定与Windows适配](10_架构决策记录/ADR-ENG-004_工具链锁定与Windows适配.md)
- [ADR-ENG-005_状态机与工程参数治理](10_架构决策记录/ADR-ENG-005_状态机与工程参数治理.md)
- [ADR-TECH-001_技术路线对比_待批准](10_架构决策记录/ADR-TECH-001_技术路线对比_待批准.md)
- [ADR-TECH-002_GPUI_Rust主技术路线_已批准](10_架构决策记录/ADR-TECH-002_GPUI_Rust主技术路线_已批准.md)

## 工程契约

字段和状态设计、Windows 适配、候选参数及冻结方式。

- [Manifest与版本兼容](11_工程契约/01_Manifest与版本兼容.md)
- [IPC消息与错误契约](11_工程契约/02_IPC消息与错误契约.md)
- [动作状态与事件同步](11_工程契约/03_动作状态与事件同步.md)
- [存储与升级事务](11_工程契约/04_存储与升级事务.md)
- [Windows适配与工具链](11_工程契约/05_Windows适配与工具链.md)
- [工程参数登记表](11_工程契约/06_工程参数登记表.md)
