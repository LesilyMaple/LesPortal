# ADR-ENG-004 工具链锁定与 Windows 适配

> 日期：2026-11-18。依据用户授权，从现存 V2.7 材料重建，非恢复原文。
> 架构方向已选、待验证；本文件中的具体字段、阈值、状态枚举与实现细节为候选，尚未批准。
> 本轮仅文档；无产品代码、工程配置、依赖安装和实际测试。

## 决策与需求

ENG-Q05 已选：Rust/GPUI 具体版本通过 Gate0 确定并精确锁定，当前不猜版本。关联 TECH-002、PRD-003、DS-094/095/096/099、SYS-005/007、RD-002～006。Windows 10/11 x64 均为正式支持目标，不能以一个系统通过替代另一个。

## 候选执行策略

1. 开始编码时记录一个明确的 Rust 发布版、GPUI 发布版或完整 commit、Windows SDK/MSVC 版本与启用特性。
2. 独立记录编译目标 x86_64-pc-windows-msvc、目标 Windows build、GPU/驱动、DPI 与多屏排列。
3. 由用户验证最小窗口、中文文本输入、独立插件窗口、IPC、崩溃隔离、可取消动作、离线便携包等。
4. 通过后形成版本锁定记录并保存 Cargo.lock；未通过保留候选和失败证据，换版本只能显式记录。
5. 升级依赖须重新检查受影响 Gate0 项。主框架升级不能靠“最新”或同主版本推断兼容。

## 官方资料

- [Rust 平台支持](https://doc.rust-lang.org/rustc/platform-support.html)：x86_64-pc-windows-msvc 为 Windows 10+ 的 Tier 1 with Host Tools，不能据此代替本产品完整兼容验证。
- [GPUI README](https://raw.githubusercontent.com/zed-industries/zed/main/crates/gpui/README.md)：pre-1.0、可能破坏性变更，Windows 使用 Win32/DirectWrite。
- [Zed Windows 构建](https://zed.dev/docs/development/windows)：MSVC、Windows SDK 与 CMake 可作调查线索；这是 Zed 工程要求，不是 LesPortal 已验证依赖清单。
- [Cargo.lock 说明](https://doc.rust-lang.org/cargo/guide/cargo-toml-vs-cargo-lock.html)：锁定准确依赖信息。可复现输入还包括工具链、系统构建依赖和资源，不只一个 lock 文件。

查阅日期：2026-11-17。上游会变化，实施时应记录实际采用版本对应文档，不追随浮动网页作为不可变规格。

## 已发现的上游不一致

[Zed Windows 页面](https://zed.dev/docs/windows)提及 DirectX 11 GPU，而 Windows 开发文档提及 Vulkan。两者不能直接用作本项目最低 GPU 结论。候选策略是检查选定 GPUI 修订实际后端，再实测 Win10/11 和目标显卡；报告实际后端、驱动和失败行为。不承诺软件渲染回退，降低磨砂不等于无需 GPU。

## 适配与依赖审核

[Windows 适配契约](../11_工程契约/05_Windows适配与工具链.md)规定单实例、DPI/输入和授权辅助边界。每个非官方依赖在真正引入前记录名称、准确版本、用途、选择理由、官方仓库维护迹象和许可审核结论。本轮未新增依赖；不得把候选库名写成已安装。

Rust Windows 绑定、序列化、SQLite 绑定、异步运行时均未确定具体库与版本。优先标准库和既有官方能力，避免为便利重复引入运行时。GPUI 及间接依赖许可需针对锁定修订审核；项目许可证未冻结，不凭偏好直接宣告可按 MIT/Apache-2.0 发布。

## 验证与回退

用户执行 Gate0 并保存失败日志、环境与结论。RUNBOOK 只加入真实工程命令；当前无工程，不写虚构命令。失败先考虑已选技术路线内的版本调整；若影响产品硬约束，提交证据和替代方案，不能悄然缩减 Win10 支持或改框架。

## 2026-11-19 · M0 首组候选，待用户验证

| 构建输入 | 选择与依据 |
| --- | --- |
| Rust | `1.90.0-x86_64-pc-windows-msvc`，minimal profile，edition 2024，workspace resolver 3。GPUI 发布包元数据所指的上游基线采用 Rust 1.90，工程固定到已发布的 1.90.0。见[工程工具链](../rust-toolchain.toml)、[上游基线](https://raw.githubusercontent.com/zed-industries/zed/69e2130295c2649963eb639fc70b4f2ee8ea1624/rust-toolchain.toml)和[Rust 发行记录](https://blog.rust-lang.org/2025/09/18/Rust-1.90.0/)。 |
| `gpui`（Host 唯一新增的直接外部依赖） | Zed Industries 的 crates.io 发布包 `=0.2.2`，Apache-2.0，用于 Win32 窗口、Direct3D 11 绘制、DirectWrite 中文文本和事件循环。沿用 TECH-002，选择有固定内容校验值和随版窗口示例的发布包。关闭默认特性，仅开启 `windows-manifest`。详见[Host 清单](../crates/host/Cargo.toml)、[发布包与许可](https://docs.rs/crate/gpui/0.2.2)及[同版源码](https://docs.rs/crate/gpui/0.2.2/source/)。 |
| 原生工具 | 候选为 VS 2022 Build Tools 的 MSVC v143 x64、Windows SDK 10.0.26100.0（含资源编译器）。两机分别记录实际工具集小版本和 SDK。GPUI 的 Windows Debug 路径在运行时从编译时的 crate 源码路径读取 HLSL，验证时在各自构建机上保留缓存。见[同版构建脚本](https://docs.rs/crate/gpui/0.2.2/source/build.rs)和[Windows 渲染源码](https://docs.rs/crate/gpui/0.2.2/source/src/platform/windows/directx_renderer.rs)。 |

该 GPUI 包发布于 2025-10-22，registry SHA-256 为 `979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707`。截至本记录日期，该版本仍可从 crates.io 获取且未撤回。Zed 主仓近期仍合入 GPUI 修复，旧发布版是否有独立维护分支无法确认。[注册表记录](https://index.crates.io/gp/ui/gpui) · [上游维护记录](https://github.com/zed-industries/zed/commit/9f1c56d6f227f8d2341b007a94160eb4c061acc9)

本地示例和进程管理仅依赖 Rust 标准库。首台机器由用户生成并保存项目的 `Cargo.lock`，两台机器均以同一锁文件构建，传递依赖的版本、许可和兼容性随之核对。当前固定了 Rust 与 GPUI 的候选输入。最低 Windows build、GPU/驱动和发行依赖仍以用户实测及后续许可审查为准。[M0 PowerShell 验证](../07_质量测试与验收/07_M0_PowerShell验证.md)

### 本轮构建与运行验证分工

2026-11-19 用户委托 Agent 构建，用户执行测试和运行验证。构建机已生成项目[锁文件](../Cargo.lock)。本次选择 Release，通过 SDK 的 `fxc.exe` 在构建时编译 GPUI 着色器，两种 Windows 可使用同一对 EXE 进行运行对比。实际构建结果见[运行手册](../RUNBOOK.md)，两台验收机器分别记录 OS、GPU/驱动、DPI 和运行证据。[上游构建脚本](https://docs.rs/crate/gpui/0.2.2/source/build.rs) · [验收步骤](../07_质量测试与验收/07_M0_PowerShell验证.md)

## 2026-11-19 · Host 组件库与当前工具链

- **直接依赖。** `gpui-kit = "=0.10.0"`，由 Longbridge 维护，crate 声明 Apache-2.0。用户选择该库以复用桌面控件与主题。使用默认的 `component` 和 `assets` 特性。该版于 2026-11-16 发布，近一个月连续发布 0.8、0.9 和 0.10 系列。发布源码修订为 `f697c3133d55c64fa8a5b67926147fb3dadd276d`。[发布记录](https://index.crates.io/gp/ui/gpui-kit) · [发布包](https://docs.rs/crate/gpui-kit/0.10.0) · [官方入门](https://gpui-kit.com/docs/getting-started/)
- **配套运行时。** Kit 提供 `gpui-base`、`gpui-component` 和 `gpui-kit-assets` 0.10.0，并指定 `gpui-pre` 0.3.12。该 GPUI 快照与 Zed 修订 `d2a4fb6ded7c470be25d1541281da3882495b65b` 对应，因此采用相同的 Rust 1.98.1 构建，目标为 `x86_64-pc-windows-msvc`。Host 从 Kit 导入窗口和组件类型。插件进程与 Host 通过既有生命周期协议协作。[上游工具链](https://raw.githubusercontent.com/zed-industries/zed/d2a4fb6ded7c470be25d1541281da3882495b65b/rust-toolchain.toml) · [Kit 安装条件](https://gpui-kit.com/docs/installation/) · [工程锁文件](../Cargo.lock)
- **运行验收。** 本轮由用户在 Win10 x64 核对中文空状态、组件按钮的键鼠输入、真实子进程退出及清理。Release 构建使用 SDK 的 `fxc.exe` 预编译 HLSL。Win11 x64 保留为项目支持目标。[Windows 后端构建脚本](https://docs.rs/crate/gpui-pre-windows/0.3.12/source/build.rs) · [验证步骤](../07_质量测试与验收/07_M0_PowerShell验证.md)
