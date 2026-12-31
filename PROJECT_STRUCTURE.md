<a id="guide"></a>

# LesPortal 项目结构与架构指南

**从一个动作读懂平台**　用户在命令面板选中一个翻译动作，也可以从轮盘或快捷键触发同一目标。Host 负责识别目标、检查权限、启动插件、记录结果。翻译进程负责具体业务。把这条路径读通，就能区分「入口没有出现」「请求被拦截」「进程没有就绪」和「业务执行失败」。

| 我想了解 | 从这里读 |
| --- | --- |
| 第一次接手 | [系统与依赖](#system) → [目录树](#tree) → [启动](#boot) → [一次动作](#action) |
| 插件为什么没有响应 | [通信与进程](#ipc) → [安装与升级](#lifecycle) → [诊断顺序](#diagnose) |
| 数据存在哪里，哪些操作有风险 | [存储与权限](#data) · [发布与更新](#release) · [保留边界](#keep) |
| 开发或改造功能 | [界面组件](#ui) · [按需求定位改动](#tasks) · [维护检查](#maintain) |
| 按文件查职责 | [根目录和工程配置](#root-files) · [Host](#host-files) · [共享库与 SDK](#lib-files) · [官方插件](#plugin-files) · [脚本](#script-files) · [现行专题与本机资料](#doc-files) · [归档索引](#archive-files) |

**阅读口径**　Host 版本见 [Cargo 清单](crates/host/Cargo.toml)，协议 `HOST_API = 0.1.0`。版本、源码行为、用户已安装版本是三件独立的事。下文按源码说明实现，产品规则与工程约束查[现行文档](docs/README.md)，历史资料单列。文件索引按源码职责分组。另列 134 份本机资料与 5 个本地检查工具文件，未随源码分发的路径用等宽文字标出。`.git/` 的内部对象和 `target/` 的构建输出按用途归类。可用全文搜索查路径、符号或错误所在阶段。

<a id="system"></a>

## 1　系统全景

LesPortal 是 Windows 10/11 x64 桌面效率平台。默认交互可离线运行，完整 ZIP 随附签名插件。搜索、在线翻译、AI 和在线更新等能力各有网络边界。Rust 2024 工作区以 `crates/host` 为默认成员，工具链固定为 Rust 1.100.1、x64 MSVC。GPUI Kit 提供界面组件，GPUI Fast 负责渲染，Win32 连接系统输入与窗口，rusqlite 管理 SQLite，serde 处理契约，Tokio、Hyper 与 rustls 支持网络请求。

### 图 1　进程和系统边界

```mermaid
flowchart LR
    U["用户"] --> W["主窗 · 命令面板 · 托盘"]
    U --> OS["Windows 热键 · 鼠标"]
    subgraph H["Host 进程"]
        W --> L["插件库管理线程"]
        D["desktop 系统适配"] --> L
        L --> S["每个活动插件的 Session"]
        L --> C["Catalog"]
        L --> A["内置 AI 服务"]
    end
    OS --> D
    C --> DB[("SQLite 与受管目录")]
    S <-->|"本机命名管道"| P["独立插件进程"]
    P --> V["插件工具窗口或后台服务"]
    P --> F["授权数据目录与系统能力"]
    A --> E["用户配置的 HTTPS 服务"]
```

Host 持有安装、授权、动作索引、任务和桌面入口。插件通过消息申报动作并处理调用，某些业务也直接使用系统接口或网络。进程隔离能分开故障和生命周期，无法把任意第三方 EXE 变成安全沙箱。安装前仍需判断来源。

### 图 2　主程序分层与状态归属

```mermaid
flowchart TB
    UI["library_ui · 页面与反馈"] -->|Command| M["library · 编排与策略"]
    WIN["desktop · 托盘和输入"] -->|Command| M
    M -->|"最新 LibraryState"| UI
    UI -->|"更新绑定与入口"| WIN
    M -->|读取与事务| C["catalog · 安装和历史"]
    M -->|调度| S["session · 进程和执行"]
    C --> FS["SQLite · 包目录 · 插件数据"]
    S --> IPC["protocol · Manifest 与 Frame"]
    S --> WIN
```

图中箭头表示控制或数据流。页面通过 `Connection` 发送命令。管理线程在 [`serve`](crates/host/src/library.rs) 中收件，交给 [`dispatch_command`](crates/host/src/library/dispatch.rs) 同步处理，再按结果[推进下一轮](crates/host/src/library/cycle.rs)或结束系统会话。命令队列用 `mpsc`，状态通道容量为 1，`force_send` 可合并旧快照。页面提交用 `Command::FromPage` 的请求编号识别完成，面板有专用回执。桌面动作可能插队，因此不能用全局完成次数判断某个按钮是否成功。会话还会委托桌面层处理前台窗口等操作。

### 图 3　工作区直接依赖

```mermaid
flowchart LR
    H["host"] --> P["protocol"]
    H --> U["ui"]
    H --> E["script-editor"]
    S["script-actions"] --> E
    E --> P
    E --> U
    H --> V["translation-preferences"]
    T["translation"] --> V
    S --> P
    S --> U
    T --> U
    T --> P
    T --> R["sdk-runtime"]
    H --> F["recording-tool"]
    C["screenshot"] --> F
    C --> P
    C --> U
    Q["quick-preview"] --> F
    Q --> P
    Q --> U
    G["clipboard / volume / smart-search / file-unlocker / example"] --> P
    G --> U
    N["window-topmost / SDK 四个示例"] --> R
    R --> P
    K["sdk 命令行"] --> P
    K --> L["ui-lint"]
    B["20 个含检查构建依赖的成员"] -.->|构建时| L
    I["catalog-signer · 独立签名工具"]
```

在工作区根目录运行 `python -X utf8 scripts/check_architecture.py` 可复核平台和独立模板的本地依赖，CI 同步执行。检查器读取 Cargo 展开的工作区成员清单，覆盖重命名、工作区继承、各目标和构建、开发依赖。它逐条检查成员声明的路径依赖，不展开工作区外的依赖图。

同一命令检查 Host 和官方插件的[操作反馈](docs/03_界面与交互规范/共享组件与交互规范.md#窗口内操作反馈)与[桌面短提示](docs/03_界面与交互规范/共享组件与交互规范.md#桌面短提示)。`ARCH007`～`ARCH014` 覆盖任务操作、表单和独立设置，`ARCH015`～`ARCH026` 覆盖交接与呈现、队列、插件局部状态和原生入口。重构相关函数时同步核对规则。

- Host 不得依赖任何插件包，普通、构建和开发依赖都受此限制。两端共用的实现放入独立库。
- 插件之间不直接依赖。其他成员不得依赖 Host 或插件。因此即使通过共享库间接引入，检查也能指出哪个成员引用了应用层。
- [SDK 生成器](crates/sdk/src/scaffold.rs)为五类模板复制 protocol 和 ui-lint，window 另带 ui，其余四类另带 sdk/runtime。检查器同时核对示例入口和随附库。比如 protocol 新增对 ui 的依赖，仓内可以解析，四个无窗口模板会缺少该库。变更模板分发范围时同步核对检查规则，保留独立工程的生成、编译和打包验收。

共 **23 个成员**。图按 [Cargo.toml](Cargo.toml) 和各成员清单合并同类边，省略 `lesportal-` 前缀与外部依赖。虚线是构建关系，20 个成员指除 `protocol`、`catalog-signer` 和 `ui-lint` 自身外的所有成员。`sdk` 还在运行时使用检查器。`ui-lint` 同时提供库、命令行和编译检查基础设施。

- **共享库变更**　Host 与脚本动作、翻译、截图插件分别共用[脚本编辑器](#libs-script-editor)、[翻译偏好库](#libs-translation-preferences)和[录屏工具库](#libs-recording-tool)。只替换插件 ZIP 不会更新已经编进 Host 的代码。改动共享实现后要分别核对两端。
- **插件开发路径**　`sdk/runtime` 是运行库，`crates/sdk` 是生成、检查和模拟工程的 CLI。四个无独立窗口的 SDK 示例加上取材于 `examples/process-plugin` 的窗口模板，共五类。独立 SDK 的文件集由构建逻辑选取，新增源码还要核对导出的工程。
- **范围演进**　CR-001 规定初版空平台，后续正式完整包采用离线随附、首次选择启用。浏览器操作和旧独立 AI 提供者已退出当前官方目录。退役清单、旧库迁移和历史签名包仍有用途。

<a id="tree"></a>

## 2　目录树

相同结构合并展示。`src/foo.rs` 声明的子模块通常在 `src/foo/`。下方文件表给出每个叶子文件的路径。`package/manifest.json` 决定插件身份和入口，`Cargo.toml` 决定 Rust 构建目标。

```text
LesPortal/
├─ Cargo.toml · Cargo.lock · rust-toolchain.toml    工作区、依赖解析、编译器
├─ README.md · PROJECT_STRUCTURE.md · LICENSE        使用、开发导航、许可
├─ AGENTS.md                                       本机协作约定、目录专属规则与文档入口
├─ .cargo/ · .githooks/ · .github/workflows/       编译包装、提交与远端审查
├─ crates/
│  ├─ host/src/                                    平台主程序
│  │  ├─ main.rs · single_instance.rs                入口分流与单实例
│  │  ├─ installation/ · host_update/ · official/    数据目录、主程序更新、插件更新源
│  │  ├─ desktop/                                   托盘、快捷键、选区、回贴、前台窗口
│  │  │  └─ wheel/                                  输入、命中、覆盖层、右键回放与管理员窗口兼容
│  │  ├─ library_ui/                                主窗、设置、管理器、面板和轮盘编辑
│  │  ├─ library/                                   命令、权限、升级与任务调度
│  │  │  └─ runtime/ai/transport/                    AI 调用及上游响应解析
│  │  ├─ session/                                   子进程、管道分发、回执、强停
│  │  └─ catalog/                                   SQLite、包文件、迁移、升级日志
│  ├─ protocol/src/                                清单、帧、管道和数据校验
│  ├─ recording-tool/src/                          FFmpeg 检测、配置与媒体子进程管理
│  ├─ script-editor/src/                           脚本模型、环境探测与编辑器
│  ├─ translation-preferences/src/                 翻译来源、阅读配色与专注阅读偏好
│  ├─ ui/{src,resources}/                          共享 GPUI 组件、图标、主题与语言
│  ├─ ui-lint/{src,driver,build}/                   静态规则、编译器语义和受控生成
│  ├─ sdk/src/                                     插件开发命令行
│  └─ catalog-signer/src/                          发行目录签名
├─ plugins/                                        各插件分别维护清单和程序
│  ├─ clipboard/src/{data,native,ui}/               剪贴板历史与回贴
│  ├─ file-unlocker/src/{scan,graph}/              本地文件占用检查、关系图与处理
│  ├─ quick-preview/src/{content,view,window}/      空格预览本地文件
│  ├─ screenshot/{src,assets,tools/vision}/         截图、录屏、工具栏与识别桥接
│  ├─ script-actions/src/{runner,store,session,…}/  脚本执行、存储、会话与导入导出
│  ├─ smart-search/src/                            智能搜索与引擎
│  ├─ translation/src/{session,ui}/                翻译、来源与结果交互
│  ├─ volume/src/{audio,window}/                   系统音频与混音器
│  └─ window-topmost/src/                          请求置顶触发窗口
├─ examples/process-plugin/                        开发模式样例、运行时与升级样本
├─ sdk/
│  ├─ runtime/src/                                 插件端通用会话
│  ├─ examples/{action,ai,background,minimal}/      独立示例
│  └─ skills/lesportal-plugin-dev/                  随包中文开发指南及 references/
├─ scripts/                                        检查、构建、签名、分包、投放与发布
├─ docs/                                          现行专题与维护入口
│  ├─ 01_产品与功能/ · 02_架构与工程契约/              行为、进程、协议与存储
│  ├─ 03_界面与交互规范/                            正式基线、窗口和手势
│  ├─ 04_插件开发规范/ · 05_安全与隐私/              开发、分发、数据与许可
│  ├─ 06_测试与验收/                               可复用场景及证据边界
│  ├─ 07_后续规划/                                 范围与本机需求追踪
│  └─ 本机/                                        维护手册与决策记录，仅完整工作区可见
├─ archive/                                       原始需求、历史决策、验收、原型与 MVP 资料
└─ target/                                         生成物、验收证据、发行批次和本机运行库
```

**同名目录有不同用途。** `crates/host/src/desktop/wheel/target/` 保存轮盘目标测试源码。根目录 `target/` 里也有运行数据和法律材料，不能用递归匹配目录名的方式清理。

<a id="boot"></a>

## 3　程序如何启动和退出

### 图 4　启动分流

```mermaid
flowchart TD
    A["main"] --> W{"--wheel-helper？"}
    W -->|是| X["输入辅助进程 · 不开库、不加载插件"]
    W -->|否| B{"更新、目录校验或便携预装命令？"}
    B -->|是| C["执行对应命令并返回退出码"]
    B -->|否| D["run · 解析参数与版本入口"]
    D --> E{"acquire_or_activate 取得主实例？"}
    E -->|否| F["通知原实例后返回"]
    E -->|是| G["按模式处理更新中断，定位并保护数据目录"]
    G --> H{"指定 --dev-plugin？"}
    H -->|是| I["PluginSupervisor + 开发 MainWindow"]
    H -->|否| J["LibraryService 创建 Connection"]
    J --> K["后台打开 Catalog，恢复任务和升级"]
    J --> L["GPUI 初始化主题与 LibraryWindow"]
    L --> M["Desktop 安装托盘、输入与轮盘"]
    K --> N["按启用和后台开关恢复服务，进入 serve"]
    N -->|状态快照| L
```

1. [main.rs](crates/host/src/main.rs) 先分流[输入辅助进程](crates/host/src/desktop/wheel/elevated.rs)和维护命令，再进入 `run`。[single_instance.rs](crates/host/src/single_instance.rs) 负责单实例和唤醒。普通平台路径先检查中断更新，[installation.rs](crates/host/src/installation.rs) 按文件名及构建特性选库。用户取消恢复时可以直接结束。
2. [LibraryService::open_platform](crates/host/src/library.rs) 在 `plugin-library` 线程开诊断写入器和数据库，执行 `reopen_tasks → load_official（非 Debug）→ refresh → resume_upgrades`。恢复完成后才置为可写。开库失败会记录 `catalog_open` 并向页面发送失败快照，更新健康检查下还会返回失败。
3. [LibraryWindow::new](crates/host/src/library_ui.rs) 接收连接，安装 [Desktop](crates/host/src/desktop.rs)，订阅状态与托盘事件。后台开库和 GPUI 创建窗口是两条并行路径。普通窗口与 [开发模式 MainWindow](crates/host/src/ui.rs) 使用不同的主管和视图。
4. **退出**　关闭到托盘仍保留进程。真正退出时，[退出协调](crates/host/src/library/exit.rs) 与会话处理在途工作。GPUI 消息循环返回后停止更新工作、关闭外观写入和主管、释放数据句柄，再完成目录切换或应用更新。排查文件占用先确认托盘和子进程。

<a id="action"></a>

## 4　一个动作从哪里来，又在哪里结束

`Manifest` 声明插件能力和动作。`TargetId` 用 `plugin + action + 可选 config` 区分默认动作和命名配置。`PanelEntry` 是供入口选择的候选项。一次运行有自己的 `execution_id`，进程会话另有 `runtime_id`。因此更换快捷键、重新启动插件和重试动作分别改变不同的对象。

**用翻译动作跟一遍代码。** [翻译清单](plugins/translation/package/manifest.json) 声明 `org.lesportal.translation` 的 `translation.open`。Host 将候选和当前配置交给下图的公共路径。到达[翻译会话](plugins/translation/src/session.rs)后，平台 AI 经 `start_ai` 请求 Host，直连来源由 [start_lookup](plugins/translation/src/session/lookup.rs) 处理。若新动作正常但旧快捷键失效，先查[旧动作迁移](crates/host/src/catalog/translation_actions.rs)，它同时处理旧的 `translation.youdao` 绑定、收藏、槽位和入口偏好。若只有某个来源失败，优先查该来源的网络适配和[插件诊断](plugins/translation/src/session/diagnostics.rs)。

### 图 5　三个入口如何汇合

```mermaid
flowchart LR
    P["面板检索 · PanelCommand"] --> T["prepare_target"]
    W["轮盘松手 · WheelCommand"] --> R["复核场景与槽位"]
    R --> T
    K["WM_HOTKEY 或后备钩子"] --> B["trigger_binding 解析当前绑定"]
    B --> T
    T --> V["request_target · 可用性、输入、风险策略"]
    V -->|拒绝| D["诊断和原处反馈"]
    V -->|每次确认| Q["等待确认并复核目标"]
    V -->|允许| I["invoke_runtime / invoke_traced"]
    Q -->|通过| I
    I --> S["Session 执行并更新状态"]
    S --> F["CompletionTracker 冻结反馈方案"]
    F --> H["HistoryState 尝试写回历史"]
    H -->|允许交接| A["释放结果保护，按方案排入反馈队列"]
```

| 阶段 | 主要实现 | 排查重点 |
| --- | --- | --- |
| 候选枚举 | [入口偏好](crates/host/src/library/entrypoints.rs) · [panel_entries 与 prepare_target](crates/host/src/library/panel.rs) | 动作清单支持的入口、用户开关、当前安装状态及命名配置共同决定候选。面板的 [search_index 和 filter](crates/host/src/library_ui/palette.rs) 再做本地检索。 |
| 窗口与场景 | [黑名单](crates/host/src/desktop/blacklist.rs) · [轮盘驱动](crates/host/src/desktop/wheel.rs) · [绑定复核](crates/host/src/library/wheel.rs) | 区分动作快捷键、面板唤起键、轮盘三种暂停项。24 位轮盘的命中、应用场景和持久化槽位属于不同层。 |
| 参数与策略 | [上下文](crates/host/src/desktop/context.rs) · [选区许可](crates/host/src/library/selection.rs) · [request_target](crates/host/src/library/activity.rs) | 在执行前重新解析动作和参数。按能力保留前台目标，检查依赖、停用或升级状态。启用后的用户动作默认直接执行，高风险动作遵守用户的拒绝或每次确认设置。 |
| 调度与回执 | [runtime.rs](crates/host/src/library/runtime.rs) · [dispatch.rs](crates/host/src/session/dispatch.rs) · [历史与投递](crates/host/src/catalog/activity.rs) | 核对进程就绪、接收和最终结果。`Accepted` 仅表示已接收。调用脚本管理入口会打开设置，运行已保存脚本还需复核修订号。 |
| 终态交接 | [CompletionTracker](crates/host/src/library/completion.rs) · [HistoryState](crates/host/src/library/history.rs) · [渠道回执](crates/host/src/library/feedback.rs) | 区分任务终态写回、界面展示确认与各渠道回执。写回重试沿用首次冻结的方案。 |

### 图 6　从面板运行一次已保存动作

```mermaid
sequenceDiagram
    actor U as 用户
    participant V as 命令面板
    participant L as 插件库
    participant C as Catalog
    participant S as Session
    participant P as 插件进程
    U->>V: 选中候选并提交
    V->>L: PanelCommand Submit 与触发上下文
    L->>L: 解析 TargetId、输入和入口权限
    opt 需要用户逐次确认
        L-->>V: 返回确认请求
        V->>L: Confirm 并携带令牌
        L->>L: 复核后继续
    end
    L->>S: 调度执行，必要时启动会话
    L-->>V: 返回提交回执
    S->>P: action.invoke
    P-->>S: action.accepted
    alt 成功
        P-->>S: action.result
    else 失败
        P-->>S: action.error
    end
    S-->>L: 同步执行状态
    L->>L: CompletionTracker 按首次观察到的终态冻结方案
    L->>C: HistoryState 写回任务终态
    C-->>L: 写回成功
    L->>L: 交接一次并释放结果保护
    L-->>V: 状态更新或反馈
```

图示普通调用成功提交后的主路径，面板可提前收起。取消、插件退出、前台移交和子调用会产生其他分支。若动作已经开始而进程意外中断，应先查执行记录，特别是脚本等可能产生外部副作用的动作。

<a id="ipc"></a>

## 5　Host 与插件怎样通信

### 图 7　管道握手和能力协商

```mermaid
sequenceDiagram
    participant H as Host 会话主管
    participant W as Windows 管道和进程
    participant P as 插件
    H->>W: 创建命名管道和受管子进程
    W->>P: 传递管道名及运行身份
    P->>W: 打开本机管道
    W-->>H: 核对对端进程身份
    H->>P: session.hello，Host API 与特性
    P->>H: registry.prepare，版本、动作与特性
    H->>H: 比对已安装清单和必需能力
    alt 普通会话通过
        H->>H: 标记 Ready，开始处理请求
    else 候选升级且协商了迁移
        H->>P: upgrade.prepare
        P-->>H: upgrade.prepared 或 upgrade.rejected
    else 身份或注册不符
        H->>H: 失败并回收进程
    end
```

- [pipe.rs](crates/protocol/src/pipe.rs) 核对本机管道两端的进程身份。[session.rs](crates/host/src/session.rs) 创建服务端，传递 `LESPORTAL_PIPE_NAME` 等环境信息，[child.rs](crates/host/src/session/child.rs) 管理进程和 Job Object。插件可以使用 [SDK 运行库](sdk/runtime/src/lib.rs) 或直接实现同一协议。
- [Frame / Message](crates/protocol/src/lib.rs) 使用四字节小端长度加 JSON 内容，单帧最大 1 MiB，清单上限 256 KiB。会话校验协议和实例身份，握手对照版本、动作快照与协商特性。修改序列化名字要同时检查发送、接收、示例、模拟器与兼容性。
- **会话和任务分别判断。** `SessionPhase` 包含 Starting、Handshaking、Ready、Failed、Exited。`ExecutionState` 另有 Queued、Pending、Running、CancelRequested 等在途状态，终态还区分取消、交互关闭、失败、中断、强停及结果未知。特定桌面能力须经 [分发检查](crates/host/src/session/dispatch.rs)，前台窗口交接还需核对目标。强停使用 [进程身份记录](crates/host/src/catalog/process_identity.rs) 与 [强停逻辑](crates/host/src/session/force_stop.rs)，不能仅凭 PID 判断。

<a id="lifecycle"></a>

## 6　插件从安装到卸载

### 图 8　用户看到的生命周期

```mermaid
stateDiagram-v2
    state "未安装" as Missing
    state "已安装且停用" as Off
    state "已启用" as On
    state "等待在途任务结束" as Drain
    state "升级与恢复" as Updating
    [*] --> Missing
    Missing --> Off: 新库随附或已安装但启用失败
    Missing --> On: 用户选包且安装启用成功
    Off --> On: 勾选或手动启用
    On --> Drain: 停用或卸载
    Drain --> Off: 完成停用
    Drain --> Missing: 完成卸载
    Off --> Missing: 卸载
    Off --> Updating: 校验更高版本
    On --> Updating: 校验更高版本
    Updating --> Off: 原开关关闭
    Updating --> On: 原开关开启且恢复成功
```

| 来源或操作 | 规则和实现 |
| --- | --- |
| 手动导入 | [inspect_import](crates/host/src/library/governance.rs) 先比较 ID 与版本。[archive.rs](crates/host/src/catalog/archive.rs) 和 [package_files.rs](crates/host/src/catalog/package_files.rs) 负责读取与暂存。由安装事务区分首次安装与同版重导。新装在核对偏好后尝试启用，偏好读取或启用失败会保留安装结果。同版重导不会撤销手动停用。 |
| 完整包随附 | [签名目录](crates/host/src/official.rs)验证通过后，[prepare_official](crates/host/src/catalog/official.rs) 只给全新 Release 库一次初始化机会，安装兼容的随附插件并保持停用。首次勾选后启用，卸载后需手动导入才能重装。 |
| 手动检查更新 | [管理线程](crates/host/src/library/official.rs)按用户覆盖、清单声明的顺序确定已安装插件的 GitHub 仓库。两者均缺失时，经核验的随附旧包及从 LesPortal 仓库更新的旧包沿用该仓库。共用仓库的插件复用分页结果，各自选择最高兼容正式版。 |
| 更新目录 | [Inbox](crates/host/src/library/debug_updates.rs) 在 Release 也运行，仅处理已安装插件的更高正式版本。[回执表](crates/host/src/catalog/debug_updates.rs) 使用 ZIP 的 SHA-256 去重。改文件名不会重新执行。 |
| 后台与停用 | [生命周期判定](crates/host/src/library/lifecycle.rs) 统一核对启用、暂停恢复和后台选择。声明后台服务的插件默认随启用运行，可单独关闭或暂停。停用、升级和卸载期间限制新调用，在途工作另行收尾。 |
| 卸载 | [stops.rs](crates/host/src/library/stops.rs) 协调进程退出、强停和清理，[catalog.rs](crates/host/src/catalog.rs) 处理安装记录和保留选项。手工删除包目录会让文件和安装记录失配。 |

### 图 9　同 ID 升级如何保护原库

```mermaid
flowchart LR
    A["检查版本和清单"] --> B["排队与登记操作"]
    B --> C["等待原会话收尾"]
    C --> D["准备候选程序、配置和数据"]
    D --> E["复核候选与迁移结果"]
    E -->|通过| F["事务提交"]
    F --> G["按原开关恢复"]
    D -->|失败| R["回滚或恢复持久化操作"]
    E -->|失败| R
    R --> G
    G -->|无法恢复| X["阻止继续调用，保留诊断"]
```

[UpgradeFlow](crates/host/src/library/upgrade.rs) 管理排队、等待、检查、重试和恢复。[catalog/upgrade.rs](crates/host/src/catalog/upgrade.rs) 持久化 `upgrade_operations` 与候选配置。候选数据版本变化时要有声明及 `upgrade.prepare` 协商。兼容的敏感设置和后台 AI 授权可按[继承规则](crates/host/src/catalog/upgrade/grants.rs)迁移。进程重启后 `resume_upgrades` 读取既有进度，恢复失败要先查记录，避免手动抹掉事务依据。

<a id="data"></a>

## 7　数据位置、授权和诊断

### 图 10　数据流与持久化

```mermaid
flowchart TD
    E["文件名与 public-release 特性"] --> R["installation 选定 profile"]
    R --> L["Catalog 锁与迁移"]
    L --> SQL[("Data/Platform/platform.sqlite")]
    L --> PK["Plugins/ 受管程序"]
    L --> PD["Data/Plugins/ 插件私有区"]
    PD --> G["standard · cache/temp · 候选代次"]
    PD --> H["按能力独立的 history"]
    R --> AP["Data/Platform/appearance.json"]
    R --> LOG["App/Runtime/ 诊断与回执"]
    A["后台管理线程"] --> L
    A --> S["session 按协商交付路径和设置"]
    S --> P["插件读写自己的数据"]
    P --> PD
```

先区分可执行文件所在目录与 `profile`。下表以 [installation::resolve](crates/host/src/installation.rs) 为准。除单独注明外，数据路径相对当前 `profile`。

| 入口 | 默认位置 | 边界 |
| --- | --- | --- |
| 自用 `lesportal-desktop.exe` | `target/x86_64-pc-windows-msvc/release/` | 程序目录就是数据根。保留原文件名和原库，不能用公开版覆盖。 |
| 公开免安装版 `LesPortal.exe` | 程序旁 `UserData/` | 自定义位置写入 `App/location.json`。[数据存储](docs/05_安全与隐私/安全与数据.md#资料库的位置与迁移)支持切换已有库、复制到空目录或恢复默认位置。 |
| `lesportal-debug.exe` | 入口旁 `profile/` | 仅显式需要 Debug 时使用。更新收件箱在程序旁 `plugin-updates/`。 |

| 状态 | 真实位置与维护边界 |
| --- | --- |
| 安装、授权、配置 | [catalog.rs](crates/host/src/catalog.rs) 持有 `Data/Platform/host.lock` 并按 `PRAGMA user_version` 迁移数据库，当前代码处理到 v17。`installations` 记录清单、来源、哈希和开关。`action_configs`、`named_configs`、`action_bindings`、`favorites` 分别服务动作设置、命名配置、绑定和收藏。注意老库升级顺序及事务。 |
| 程序与业务数据 | [package_files.rs](crates/host/src/catalog/package_files.rs) 按内容哈希定位程序，另按插件 ID 的哈希隔离业务数据。升级可使用 `generations/`。独立历史位于插件数据根下，防止回滚复活用户已清除的历史。源码树的 `plugins/` 与用户库的 `Plugins/` 不能互换。 |
| 密钥与 AI | [private_data.rs](crates/host/src/private_data.rs) 封装 Windows DPAPI。[AI 存储](crates/host/src/catalog/ai.rs) 区分连接、服务和后台授权。新装服务默认关，后台请求还需相应授权和活动后台服务。按[运行时准入](crates/host/src/library/runtime/ai.rs)通过后由 [transport](crates/host/src/library/runtime/ai/transport.rs) 发送到所选服务。迁库需考虑 Windows 账户与密钥可读性。 |
| 任务与交付 | `task_history`、`delivery_outbox`、`diagnostic_events` 分别记录执行、待投递结果和事件。业务执行成功与界面反馈送达分别记录。常规成功和启动安静处理，系统通知按插件显式开启。 |
| 主程序更新 | [host_update](crates/host/src/host_update.rs) 使用 `host-v2.json` 验证主程序更新 ZIP，备份后重启并检查健康状态。旧 `host-v1.json` 留给旧客户端，首次跨版本需按[更新说明](README.md#更新主程序)手动更新。 |
| 插件升级后清理 | [提交后的旧程序](crates/host/src/catalog/upgrade/retirement.rs)和 [随附及收件箱 ZIP](crates/host/src/catalog/debug_updates/cleanup.rs)分别核对，保留插件数据代次。离线操作见[维护命令](README.md#release-插件自动升级)。 |

<a id="diagnose"></a>

### 从症状找第一条证据

| 现象 | 先看什么 | 再追哪里 |
| --- | --- | --- |
| 启动无窗口 | 文件名、单实例、正在使用的库和 `host.lock` | [目录恢复](crates/host/src/installation/recovery.rs) 与 `App/Runtime/host-diagnostics.log` 中的失败步骤。开库前失败可查 `App/Runtime/profile-switch.log`。 |
| 只在某应用唤不起面板 | 前台进程、黑名单、按键冲突 | [激活流程](crates/host/src/desktop/panel_activation.rs) 与 `App/Runtime/panel-activation.log`。 |
| 面板可用但轮盘无动作 | 入口选择、应用场景、空槽覆盖、松手目标 | [槽位解析](crates/host/src/catalog/wheel/slots.rs)、[命中与回放](crates/host/src/desktop/wheel/input.rs) 和 [wheel_command](crates/host/src/library/wheel.rs)。 |
| 插件就绪却调用失败 | 「平台设置 → 任务与诊断」中的执行 ID、失败阶段、系统错误码、实际退出码 | [诊断](crates/host/src/library/diagnostics.rs) → [会话分发](crates/host/src/session/dispatch.rs) → 插件入口。只记录脱敏信息，排查时避免复制密钥、选区、剪贴板正文和请求内容。 |
| 更新 ZIP 没生效 | 当前库、安装版本、启用状态、ZIP 摘要 | Release 查 `App/Runtime/plugin-updates.log` 和 `debug_update_receipts`，区分待扫描、已处理、升级失败及回滚。未安装的插件需手动导入。 |

<a id="ui"></a>

## 8　窗口与共享组件

### 图 11　组件选择与约束

```mermaid
flowchart TD
    H["主窗和内嵌插件页"] --> M["main_style 与主窗控件入口"]
    P["独立插件窗口"] --> D["lesportal_ui::design"]
    M --> D
    D --> T["语义令牌与主题资源"]
    D --> C["表单、按钮、ListRow、导航和文字"]
    S["滚动内容"] --> V["ScrollContainer"]
    X["面板、轮盘、截图画布"] --> A["专用布局与获准绘制入口"]
    C --> K["GPUI Kit 与 Windows 适配"]
    V --> K
    A --> K
    L["ui-lint 源码和编译器检查"] -.-> D
    L -.-> A
```

1. **承载窗口**　主窗、内嵌插件使用[主窗入口](crates/host/src/main_style.rs)及 [design](crates/ui/src/design.rs)。独立窗口复用共享组件。主题、颜色和字阶来自[主题资源](crates/ui/resources/lesportal-pane-theme.json)和[语义令牌](crates/ui/src/design/tokens.rs)。编辑器嵌入主窗时按实际承载窗口选按钮。
2. **交互范围**　带框列表内缩 8 DIP，详情、开关与菜单各自命中。单操作行用 [ListRow](crates/ui/src/design/row.rs)。普通单轴用 [ScrollContainer](crates/ui/src/scroll/container.rs) 的 `vertical` 或 `horizontal`，等高虚拟列表用 `uniform_list`，有句柄的视口用 `tracked_vertical` 或 `two_axis`。
3. **专用入口**　运行时轮盘走 [desktop/wheel](crates/host/src/desktop/wheel.rs)，设置预览走 [wheel_preview](crates/host/src/library_ui/wheel_preview.rs)。动作默认图标来自清单扩展 `lesportal.actionIcons`，Host 保存用户覆盖，内部条目复用 [IconPicker](crates/ui/src/icons/picker.rs) 和[样式继承](crates/ui/src/icons/style.rs)。
4. **审查边界**　遵循[正式基线](docs/03_界面与交互规范/共享组件与交互规范.md)的 UI001～UI020。十层分别检查源码、编译器语义、令牌、依赖与生成、提交与发布、绘制权限、动态取值、运行时布局、独立审批和构建证明。缺能力先扩展共享层并核对调用方。普通编译不能签发审批，预构建 EXE 和第 4 版 `.lesportal-ui` 证明成对保留。界面效果仍要在实机核对缩放、明暗主题、焦点和点击范围。

<a id="release"></a>

## 9　构建、打包和更新

### 图 12　日常构建和正式发行

```mermaid
flowchart TD
    S["工作区、锁文件和固定工具链"] --> T["检查受审策略与编译包装器"]
    T --> L["已配置的日常免安装版使用公开 Release Host"]
    L --> D["daily_install 核验并原位部署"]
    T --> P["daily_plugins 为指定插件升版签署"]
    P --> Z
    T --> B["release.py 准备或复用批次"]
    B --> Z["官方插件 ZIP 与签名目录快照"]
    Z --> F["本机 Release 收件箱与回执"]
    Z --> W["Windows 完整分包"]
    B --> H["公开 Host 及其更新包"]
    H --> W
    B --> K["独立 SDK"]
    K --> W
    W --> V["本地核验与摘要比对"]
    Z --> V
    V -->|明确发布时| G["GitHub 附件与签名目录"]
    G --> I["Host 核对索引与包，按需更新"]
```

- **只读检查**　在工作区根运行 `cargo metadata --offline --locked --no-deps --format-version 1` 可读出本地成员和直接依赖。它不编译源码。构建需要 x64 MSVC、Windows SDK 和固定 Rust 组件，首次或受保护工具更新后按 [README](README.md) 准备 `Prepare.ps1`。
- **本机交付**　已配置 `.lesportal-daily.json` 的工作区用 [daily_install.py](scripts/daily_install.py) 构建公开 Release，校验后才按需退出对应程序，备份并原位更新后恢复原启停状态。仅热投放插件时保持 Release 在线。核对安装版本、内容哈希、开关和升级回执。命令见[日常免安装版交付](README.md#日常免安装版交付)。
- **正式发行**　`python -X utf8 scripts/release.py` 默认联网只读比较。`--prepare` 会在本机准备批次，`--publish` 才发布，`--plugins-only` 收窄范围。Windows 包用 `python -X utf8 scripts/publish_windows.py --check <发行目录>` 核对。相同版本的插件保持原签名 ZIP，断线续用原命令与 `target/release-batches/`。仅发插件时可跳过新版 Host 和 Windows 分包。
- **两套核验**　发行目录的 Ed25519 签名由 [catalog-signer](crates/catalog-signer/src/main.rs) 生成，Host 以内嵌公钥验签并核对包摘要。UI 构建证明由[编译链](crates/ui-lint/driver/trust.rs)绑定源码、策略和 EXE。两者用途不同。日常交付与正式分发都验证公开构建。未启用日常交付的克隆保留旧版自用同步。

<a id="tasks"></a>

## 10　按需求定位改动

| 我想做什么 | 第一站 | 接着检查 | 最容易漏掉的影响 |
| --- | --- | --- | --- |
| 新增官方插件 | [根工作区](Cargo.toml) · [最小示例](sdk/examples/minimal/src/main.rs) | 插件 Cargo、清单、[构建检查](crates/ui-lint/build/check.rs)、[官方发现](scripts/official_plugins.py) | ID、版本、声明能力、专属设置、多动作默认图标、后台开关与签名快照 |
| 调整主窗布局 | [LibraryWindow](crates/host/src/library_ui.rs) | [shell](crates/host/src/library_ui/shell.rs)、[标题栏](crates/ui/src/titlebar.rs)、[初始定位](crates/host/src/main.rs) | 内嵌编辑器、窗口缩放、焦点和主题切换 |
| 新增共享控件 | [design.rs](crates/ui/src/design.rs) | [控件](crates/ui/src/design/controls.rs)、[令牌](crates/ui/src/design/tokens.rs)、[检查策略](crates/ui-lint/ui.policy) | 同类调用点、独立审批、SDK 模板和运行时约束 |
| 改搜索或排序 | [palette.rs](crates/host/src/library_ui/palette.rs) | [候选](crates/host/src/library/panel.rs)、[收藏与配置](crates/host/src/catalog/panel.rs) | 搜索文本与动作参数、配置变更后的索引刷新 |
| 改轮盘手势或槽位 | [命中几何](crates/host/src/desktop/wheel/geometry.rs) | [输入](crates/host/src/desktop/wheel/input.rs)、[场景](crates/host/src/catalog/wheel/scenes.rs)、[编辑](crates/host/src/library_ui/wheel_board.rs) | 右键回放、跨屏定位、盘外动作、覆盖与恢复继承 |
| 改开机自启动 | [设置开关](crates/host/src/library_ui/desktop_settings.rs) | [管理线程](crates/host/src/library/activity.rs) · [登录快捷方式](crates/host/src/installation/login.rs) | 首次默认开启、已有启动项、系统禁用、托盘启动、独立资料库 |
| 改高权限窗口兼容 | [辅助进程管理](crates/host/src/desktop/wheel/elevated.rs) | [开关](crates/host/src/library_ui/desktop_settings.rs)、[偏好](crates/host/src/desktop/preferences.rs)、[启动和通信](crates/host/src/desktop/wheel/elevated/transport.rs) | 取消授权、断开、重试以及普通窗口与管理员窗口的右键行为 |
| 改快捷键 | [注册与后备钩子](crates/host/src/desktop/hotkey.rs) | [录制](crates/host/src/desktop/shortcut_capture.rs)、[平台偏好](crates/host/src/desktop/preferences.rs)、[动作绑定](crates/host/src/library/activity.rs) | 唤起、面板导航与动作绑定三类冲突分别处理 |
| 改空格预览 | [文件列表与空格](crates/host/src/desktop/file_preview.rs) · [快速预览插件](#plugins-8) | [视图选中项](crates/host/src/desktop/file_preview/shell.rs)、[启用条件](crates/host/src/library/quick_preview.rs)、[内容读取](plugins/quick-preview/src/content.rs) | 焦点、黑名单、选中项变化、两端的扩展名和本地路径检查 |
| 改文件占用检查与处理 | [文件解锁器](#plugins-9) · [调用参数](crates/host/src/library/file_unlocker.rs) | [原视图](crates/host/src/desktop/context.rs)、[本地检查](plugins/file-unlocker/src/scan.rs)、[进程操作](plugins/file-unlocker/src/actions.rs) | 三入口、只读复查、目标身份、策略变化和处理后的新结果 |
| 改动作执行或权限 | [request_target](crates/host/src/library/activity.rs) | [运行时](crates/host/src/library/runtime.rs)、[分发](crates/host/src/session/dispatch.rs) | 三入口复核、脚本运行、跨插件父子任务、取消和结果未知 |
| 改任务历史或完成反馈 | [终态交接](crates/host/src/library/completion.rs) · [历史读写](crates/host/src/library/history.rs) | [数据存储](crates/host/src/catalog/activity.rs)、[快照](crates/host/src/library/publication.rs)、[退出](crates/host/src/library/exit.rs) | 待交接结果的背压、权限变化、旧运行代归档、清空历史后的子调用回传 |
| 改退出流程 | [ExitControl](crates/host/src/library/exit.rs) | [管理轮次](crates/host/src/library/cycle.rs)、[渠道回执](crates/host/src/library/feedback.rs)、[在线更新](crates/host/src/library/official.rs) | 继续运行后恢复更新、展示确认、放弃时整批复核、重复关闭和系统关机 |
| 扩展插件通信 | [消息定义](crates/protocol/src/lib.rs) · [清单](crates/protocol/src/manifest.rs) | [会话](crates/host/src/session.rs)、[SDK](sdk/runtime/src/lib.rs)、[模拟器](crates/sdk/src/simulate.rs) | 可选能力协商、旧包、独立模板、[随包说明](sdk/skills/lesportal-plugin-dev/SKILL.md) |
| 改插件安装、卸载或升级 | [导入](crates/host/src/library/governance.rs) · [停用与卸载](crates/host/src/library/stops.rs) | [目录同步](crates/host/src/library/catalog_sync.rs)、[升级流程](crates/host/src/library/upgrade.rs)、[持久化](crates/host/src/catalog/upgrade.rs) | 同版停用不变、导入和卸载后补读、候选数据迁移、授权与断电恢复 |
| 改插件更新源 | [更新源表单](crates/host/src/library_ui/manager/update_source.rs) · [来源选择](crates/host/src/library/official.rs) | [清单](crates/protocol/src/manifest.rs)、[用户偏好](crates/host/src/catalog/governance.rs)、[Release 附件](crates/host/src/official/github.rs) | 清空覆盖恢复默认、切换来源后旧检查结果失效、下载后复核原安装 |
| 改个人云同步 | [设置](crates/host/src/library_ui/cloud_page.rs) · [协调](crates/host/src/cloud/manager.rs) | [模块索引](#host-cloud) · [设计和验收条件](docs/07_后续规划/云同步技术设计.md) | 检查凭据隔离、预览与撤销、恢复和离线冲突 |
| 改数据库结构 | [catalog.rs](crates/host/src/catalog.rs) | 对应子模块、[快照](crates/host/src/catalog/snapshot.rs)、[目录切换](crates/host/src/installation/switch.rs) | 新旧库、只读探测、升级回退和卸载留存 |
| 设计个人云同步（规划） | [云同步技术设计](docs/07_后续规划/云同步技术设计.md) | [范围与隐私](docs/07_后续规划/云同步技术设计.md#policy)、[插件协议草案](docs/07_后续规划/云同步技术设计.md#plugins) | 本机选择、禁传、跨机身份、离线冲突、删除与恢复 |
| 改 AI 服务 | [设置命令](crates/host/src/library/ai_settings.rs) | [连接存储](crates/host/src/catalog/ai.rs)、[调度](crates/host/src/library/runtime/ai.rs)、[SDK 调用](sdk/runtime/src/ai.rs) | 前后台准入、密钥、取消、流式响应与脱敏 |
| 修改智能搜索设置 | [主窗设置表单](crates/host/src/library_ui/smart_search.rs) · [离开确认](crates/host/src/library_ui/ai_settings/confirm.rs) | [插件识别与网址生成](plugins/smart-search/src/route.rs) | 对齐引擎别名、占位符、来源和编码。主窗仅本地预览，插件启动时读取保存值 |
| 修改脚本或翻译设置 | [脚本嵌入](crates/host/src/library_ui/script_settings.rs) · [插件设置](crates/host/src/library_ui/plugin_settings_body.rs) | [脚本编辑器](crates/script-editor/src/lib.rs)、[翻译偏好库](crates/translation-preferences/src/lib.rs) | 双端代码、公开特性与库版本，不能仅检查插件 EXE |
| 修改剪贴板历史 | [浮窗](plugins/clipboard/src/ui/panel.rs) · [历史行](plugins/clipboard/src/ui/history_row.rs) · [悬停预览](plugins/clipboard/src/ui/hover.rs) · [插件设置页](crates/host/src/library_ui/clipboard_settings.rs) | [设置协议](crates/protocol/src/clipboard.rs) · [插件控制器](plugins/clipboard/src/controller.rs) | 旧插件兼容、后台授权、预览与清理确认、原窗口回贴 |
| 修改截图录屏设置 | [插件详情](crates/host/src/library_ui/detail.rs) · [设置控件](crates/host/src/library_ui/recording_settings.rs) | [配置存取](crates/host/src/catalog/recording_tool.rs) · [工具校验](crates/recording-tool/src/ffmpeg.rs) | 主程序负责选择与确认，插件在录屏前校验文件，两端一起交付 |
| 修复启动异常 | [main::run](crates/host/src/main.rs) | [版本识别](crates/host/src/installation.rs)、[单实例](crates/host/src/single_instance.rs)、[开库](crates/host/src/library.rs) | 区分启动前退出、开库失败和窗口激活失败 |
| 新发一版 | [release.py](scripts/release.py) | [输入快照](scripts/release_inputs.py)、[分包](scripts/package_windows.py)、[发布核验](scripts/publish_windows.py) | 既有批次、插件不可变摘要、第三方声明、SDK 和两份签名目录 |

<a id="keep"></a>

### 维护风险与清理边界

| 容易误判的内容 | 保留理由与判断方式 |
| --- | --- |
| `ui.rs` 与 `library_ui.rs`、`plugin_process.rs` 与 `session.rs` | 开发模式和正常平台各自有入口。共同协议有演进分叉风险，修改握手时要核对两套主管。 |
| `debug_updates.rs`、M1 包装脚本、M4 核验程序、空预装清单 | 前者同时服务 Release。其余服务历史复现或自定义便携包，与正式签名发行并存。删除前先迁移调用点及手册。 |
| `examples/process-plugin/src/bin/` 与多份样例清单 | Cargo 自动发现二进制，便携打包按字母动态拼接 A/B/C 文件名。部分样例还供编译期嵌入。窗口模板有意排除其他示例入口。 |
| 同名资源与重复许可 | 图标按清单、资源表或编译期引用。设计研究与截图插件各自带 Lucide 许可，字节相同仍需独立归属。 |
| `target/m4-build/cargo/`、`target/release/`、`target/x86_64-pc-windows-msvc/` | 构建根、工具及桌面库可能同时存在。不同工作区的同名程序分开输出，先核对实际目标、配套证明和活动库。 |
| `target/official-releases/`、`release-batches/`、`windows-releases/`、`sdk-releases/` 和各插件发行目录 | 发行、重试与版本追溯需要原始 ZIP、索引和签名。退役插件的历史批次也可能仍被引用。 |
| `target/github-portable-work-20261211/` 和 `target/screenshot-third-party/` | [build_batch](scripts/release.py) 仍可回退读取旧目录内的许可资料，截图新版也依赖带旧版本号的媒体材料。按日期清理会破坏发行。 |
| `target/m*-verification/`、`*-acceptance/`、`feature-review/`、`qa/`、`ui-review-template/` | 混有验证脚本、诊断、历史样本和带证明的程序。可回收范围取决于还需复现哪些版本，保留到明确归档范围后处理。 |

<a id="maintain"></a>

### 如何保持这份指南准确

- 移动、新增、删除文件时，在对应分组同步修订路径、职责和上下游。以 `git ls-files` 对照下方文件表，连同本机资料单独核对。避免把生成缓存加入索引。检查改名是否还影响 `mod`、`#[path]`、`include_bytes!`、打包清单、审批输入和文档链接。
- 新增 crate 或变更依赖方向时，在仓库根回读 Cargo 元数据并更新图 3。修改状态、消息、存储、发布规则时，更新相应图、调用链和任务导航。图表示业务关系，精确分支和错误处理以对应代码为准。
- 保持相对链接和章节锚点有效，用 Mermaid 解析器核对图表。随功能提交文档变更，保留技术决策、风险和验证证据的各自来源。源码检查不能代替 Windows 实机验证，也不能推断远端已经启用合并限制。

## 11　逐文件索引

表中路径从各组目录开始，链接定位到仓库内文件。先按组定位，再看每行的入口符号、相邻模块与改动影响。[返回总览](#system)

<a id="root-files"></a>

### 11.1　根目录与工程检查

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [PROJECT_STRUCTURE.md](PROJECT_STRUCTURE.md) | 本指南，串联源码、流程、数据和文件索引 | 目录调整时同步维护章节锚点与覆盖范围 |
| [README.md](README.md) | 用户使用、开发环境、构建及发布命令 | 发行入口、CLI 和目录规则变化时同步 |
| [LICENSE](LICENSE) | 项目自有代码 MIT 许可 | 分包时保留，另核第三方材料 |
| [Cargo.toml](Cargo.toml) | 列出成员，默认构建 Host，统一 edition 与最低 Rust 版本 | 新增官方插件、示例或工具从这里登记 |
| [Cargo.lock](Cargo.lock) | 固定工作区依赖解析结果 | 依赖变更还需核对审查快照和分发声明 |
| [rust-toolchain.toml](rust-toolchain.toml) | 固定 Rust 版本与目标平台 | 升级时同步编译器驱动、CI、SDK 和受审记录 |
| [.cargo/config.toml](.cargo/config.toml) | 设置 `rustc-workspace-wrapper` | 构建依赖本机已准备的驱动。`.cargo/` 下另有 `lesportal-ui-driver` 与 `lesportal-ui-compiler` 的 EXE、PDB 及 `lesportal-ui-tools.txt`，共 5 个本机生成文件 |
| [.gitattributes](.gitattributes) | 验签公钥按二进制处理，提交钩子使用 LF | 避免文本换行转换破坏公钥或脚本 |
| [.gitignore](.gitignore) | 根目录白名单和局部产物排除 | 保留本机文档与源码的分发边界，精确区分不同层级的 target |
| [.githooks/pre-commit](.githooks/pre-commit) | 优先使用已安装的受信工具检查完整提交索引 | 实际钩子由 `core.hooksPath` 选择，不能以工作树代替暂存树 |
| [.github/CODEOWNERS](.github/CODEOWNERS) | 为检查器、平台底座、发布和特定绘制路径声明审查人 | 还需仓库实际开启对应合并要求 |
| [ui-lint.yml](.github/workflows/ui-lint.yml) | 核验受审规则、架构依赖、成员目标、公开特性与五类独立模板 | 使用固定编译器和 Windows 环境 |
| [ui-policy.yml](.github/workflows/ui-policy.yml) | 使用可信基线审核候选提交并回报状态 | 候选树只作为输入，避免在受信任务里运行候选代码 |
| [cloud-build.yml](.github/workflows/cloud-build.yml) | 在 GitHub 托管 Windows 环境编译，单独为归档生成构建证明 | 主仓库 main 手动触发，不持有发布私钥 |

<a id="host-files"></a>

### 11.2　Host（crates/host）

[启动、进程入口与公共辅助](#host-1) · [数据位置与恢复](#host-2) · [插件更新源与主程序更新](#host-3) · [插件进程与会话](#host-4) · [库文件、目录记录与升级事务](#host-5) · [动作、偏好与历史存储](#host-6) · [管理线程与动作调度](#host-7) · [运行时、脚本与内置 AI](#host-8) · [Windows 集成与输入上下文](#host-9) · [右键轮盘与原生绘制](#host-10) · [主窗、平台设置与反馈](#host-11) · [插件管理与专属设置](#host-12) · [动作库与命令面板](#host-13) · [轮盘配置页](#host-14)

<a id="host-1"></a>

#### 启动、进程入口与公共辅助

下表路径均相对于 `crates/host/`。`--dev-plugin` 单独运行本地示例，正常平台由 `LibraryService` 管理插件。两条入口各有窗口与进程主管。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](crates/host/Cargo.toml) | 声明 Host、`public-release` 特性及 Windows API 集 | 构建钩子来自 UI 检查器。Host 链接脚本编辑器、翻译偏好库和录屏工具库 |
| [catalog-key.bin](crates/host/catalog-key.bin) | 官方目录的 Ed25519 验签公钥 | `official.rs` 编译期嵌入，轮换时须考虑旧版 Host 和旧签名批次 |
| [resources/lesportal.ico](crates/host/resources/lesportal.ico) | 主程序图标，当前使用 [B2.2](crates/host/resources/lesportal-b2-2.svg)，另保留 [B2.1](crates/host/resources/lesportal-b2-1.svg) 矢量稿 | 换图时将选定的 SVG 导出为透明多尺寸 ICO，保留 16、20、24、28、32、40、48、56、64、72、80、96、128、256 像素各档 |
| [src/main.rs](crates/host/src/main.rs) | `run` 选择运行模式、取得单实例并建立 GPUI 窗口 | `Launch` 区分开发与平台。激活既有窗口优先于打开数据目录 |
| [src/single_instance.rs](crates/host/src/single_instance.rs) | `acquire_or_activate` 建立互斥量或通知首个实例 | `attach` 标识主窗口，检查用户身份和窗口归属 |
| [src/ui.rs](crates/host/src/ui.rs) | `MainWindow` 展示 `DevExample` 并触发启动 | 仅开发入口使用。常规主窗位于 `library_ui.rs` |
| [src/plugin_process.rs](crates/host/src/plugin_process.rs) | `PluginSupervisor` 在线程中启动、观察和结束示例子进程 | `PluginControl` 向开发窗口提供状态，`host_log` 也供平台调用 |
| [src/main_style.rs](crates/host/src/main_style.rs) | `install` 注册主窗排版，`button` 和 `back_button` 适配主窗 | [字号基准](docs/03_界面与交互规范/窗口与输入.md#access)在根布局前确定，内嵌页按实际窗口选择按钮 |
| [src/wheel_icons.rs](crates/host/src/wheel_icons.rs) | `NativeIcon` 将内置或自选图标准备为轮盘位图 | 依赖库快照与共享图标目录，避免在输入钩子中解码 |
| [src/private_data.rs](crates/host/src/private_data.rs) | `seal`、`open` 封装 Windows DPAPI 加解密 | 敏感设置依赖 Windows 身份，复制数据目录不保证能解密 |
| [src/performance.rs](crates/host/src/performance.rs) · [calls.rs](crates/host/src/performance/calls.rs) · [resources.rs](crates/host/src/performance/resources.rs) | 汇总启动、派发、接单及窗口交接，按入队就绪状态分组并按需读取资源 | 随全部任务诊断导出，Fast 另有[自动摘要](crates/host/src/performance/local.rs)，见[平台性能基准](docs/06_测试与验收/验收指南.md#performance) |
| [src/platform_log.rs](crates/host/src/platform_log.rs) | `Writer` 异步追加限长诊断，`ForegroundTrace` 汇总交接失败与取消，`record_failure` 提取错误码 | 诊断只写时间、主进程号、受控分类、执行 UUID 和数值错误码。Fast 性能摘要单独限量轮换，禁止窗口标识、路径、参数及插件输出 |

<a id="host-2"></a>

#### 数据位置与恢复（installation）

`Installation` 固定本次进程使用的位置。目录切换需要经过校验、排队和退出收尾，避免运行中的服务写入不同库。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/installation.rs](crates/host/src/installation.rs) | `identify` 识别入口，`startup` 解析程序与数据路径 | 可选目录同时受公开构建特性和 EXE 文件名约束 |
| [src/installation/login.rs](crates/host/src/installation/login.rs) | `initialize` 在开库成功后处理首次注册，`update` 回读或切换登录启动 | 公开版在管理线程操作当前用户的启动快捷方式，避免覆盖其他程序和改动系统禁用记录 |
| [src/installation/profile.rs](crates/host/src/installation/profile.rs) | `Location`、`pin`、`validate` 校验并锁定路径，`persist` 保存位置 | 独立库目录检查，默认位置无须指针，自定义位置按绝对路径保存 |
| [src/installation/recovery.rs](crates/host/src/installation/recovery.rs) | `ask`、`choose` 提供原生恢复提示和目录选择 | 位置不可用时交由用户选择，空库须经 `confirm_empty` |
| [src/installation/switch.rs](crates/host/src/installation/switch.rs) | `ProfileChange` 表示切换或复制，`finish_switch` 落实变更 | 由存储设置排队，检查目标位置和可移动性后再复制或发布 |

<a id="host-cloud"></a>

#### 个人云同步与加密备份

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/cloud.rs](crates/host/src/cloud.rs) | 范围、界面投影与命令 | 设置投影不传服务密码或访问令牌 |
| [src/cloud/manager.rs](crates/host/src/cloud/manager.rs) | 主空间、连接与暂停状态 | 只持久化已确认的凭据策略 |
| [src/cloud/manager/import.rs](crates/host/src/cloud/manager/import.rs) | 验证选项和恢复本机数据 | 导入前保留受保护的配置快照 |
| [src/cloud/worker.rs](crates/host/src/cloud/worker.rs) | 隔离后台网络与口令计算 | 关闭或撤销后停止后续请求 |
| [src/cloud/policy.rs](crates/host/src/cloud/policy.rs) | 设备、插件、分类和条目范围 | 界面和传输复用方向计算 |
| [src/cloud/schedule.rs](crates/host/src/cloud/schedule.rs) | 合批、间隔与失败退避 | 自动检查网络费率和全屏状态 |
| [src/cloud/local.rs](crates/host/src/cloud/local.rs) | 按用户和资料库隔离状态及离线备份 | 用 DPAPI 保护本机状态，独立备份不覆盖同名文件 |
| [src/cloud/crypto.rs](crates/host/src/cloud/crypto.rs) | 封装数据密钥并认证密文记录 | 区分同步、备份和恢复密钥用途 |
| [src/cloud/exchange.rs](crates/host/src/cloud/exchange.rs) | 不可变提交、版本关系和历史读取 | 正文回读后才发布提交 |
| [src/cloud/exchange/plan.rs](crates/host/src/cloud/exchange/plan.rs) | 合并、方向和冲突判断 | 本机缺项不触发跨设备删除 |
| [src/cloud/transport.rs](crates/host/src/cloud/transport.rs) | 统一读取、列举、新建和回读接口 | 只接收受限对象名 |
| [src/cloud/transport/http.rs](crates/host/src/cloud/transport/http.rs) | HTTPS、取消与退避响应 | 限制响应大小和超时 |
| [src/cloud/transport/webdav.rs](crates/host/src/cloud/transport/webdav.rs) | 坚果云及通用 WebDAV | 分段列举，建库要求不覆盖的移动操作 |
| [src/cloud/transport/s3.rs](crates/host/src/cloud/transport/s3.rs) | R2 和 S3 兼容接口 | 签署请求并检查分页 |
| [src/cloud/transport/onedrive.rs](crates/host/src/cloud/transport/onedrive.rs) | 个人账户授权与应用文件夹 | 授权凭据不进入同步对象 |
| [src/cloud/transport/xml.rs](crates/host/src/cloud/transport/xml.rs) | 受限解析目录响应 | 供 WebDAV 和 S3 使用 |
| [src/catalog/cloud.rs](crates/host/src/catalog/cloud.rs) | 构建可移植条目并复核官方内容 | 不打包数据库、插件目录和启动授权 |
| [src/catalog/cloud/actions.rs](crates/host/src/catalog/cloud/actions.rs) | 收藏、图标、快捷键和轮盘引用 | 依赖不兼容时保留本机选择 |
| [src/catalog/cloud/platform.rs](crates/host/src/catalog/cloud/platform.rs) | 外观与面板字段 | 复用既有设置校验 |
| [src/catalog/cloud/preferences.rs](crates/host/src/catalog/cloud/preferences.rs) | 三个官方插件的偏好投影 | 按允许字段校验并回写 |
| [src/library_ui/cloud_page.rs](crates/host/src/library_ui/cloud_page.rs) | 平台云同步设置 | 展示进度与恢复密钥 |
| [src/library_ui/cloud_page/connection.rs](crates/host/src/library_ui/cloud_page/connection.rs) | 授权、连接和独立备份 | 已有资料库与首次使用共用 |
| [src/library_ui/cloud_page/scope.rs](crates/host/src/library_ui/cloud_page/scope.rs) | 按项确认、冲突和恢复预览 | 改动范围后重新预览 |

<a id="host-3"></a>

#### 插件更新源与主程序更新（official / host_update）

插件统一从公开 GitHub Releases 检查更新。插件签名目录用于离线随附及兼容旧版 Host。主程序只读取 `host-v2.json`。签名或内容校验失败时停止。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/official.rs](crates/host/src/official.rs) | `verified_payload` 验证签名，解析随附的 `catalog-v1.json` 并检查包 | 首次安装与命令行验证共用规则，公开版读取 `App/Bundled/` 中的签名索引 |
| [src/official/download.rs](crates/host/src/official/download.rs) | 分页获取 Releases，支持 ZIP 分段读取和整包下载 | 校验分段响应与请求范围，区分 GitHub API 与附件下载主机，不携带用户凭据 |
| [src/official/github.rs](crates/host/src/official/github.rs) | `releases` 汇总仓库发布记录，`candidates` 按插件 ID 匹配 ZIP，按稳定 SemVer 降序排列 | 一个发布批次可有多个独立版本，同版内容冲突时停止该插件的检查 |
| [src/host_update.rs](crates/host/src/host_update.rs) | `Model` 与 `Job` 管理检查、下载、本地导入、取消和重启 | 平台更新页读取状态，`supported` 限定可用版本 |
| [src/host_update/index.rs](crates/host/src/host_update/index.rs) | 解析 `host-v2.json` 为 `Release`，`verify_distribution` 校验发行包 | 检查版本、资产地址、摘要与签名上下文，勿混用插件索引 |
| [src/host_update/backup.rs](crates/host/src/host_update/backup.rs) | `Point` 保存程序和 SQLite 的恢复点 | 恢复点存于程序目录的 `App/Runtime/host-update/`，替换程序时最后换 EXE |
| [src/host_update/apply.rs](crates/host/src/host_update/apply.rs) | `Journal` 记录交接，`helper` 等待进程退出再更新 | 处理更新 ZIP、健康回报与恢复流程，启动时先检查中断 |

<a id="host-4"></a>

#### 插件进程与会话（session）

一个 `Session` 维护插件进程及调用快照。管理线程通过它发命令并收集结果，IPC 工作线程负责管道、握手与执行状态。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/session.rs](crates/host/src/session.rs) | `Session` 负责启用、候选探测、提交、撤销与停用 | `inspect` 按需读取同一修订的字段。`SessionSnapshot` 区分进程退出和单次动作终态 |
| [src/session/child.rs](crates/host/src/session/child.rs) | `Child` 封装 Windows 进程、句柄继承和环境构造 | 创建时即加入作业对象，缩小 Host 异常后遗留写入进程的窗口 |
| [src/session/dispatch.rs](crates/host/src/session/dispatch.rs) | `drive` 接收唤醒并推进 IPC，`InFlight` 管理在途调用，写出后短时加快接单检查 | 写入调用帧前复核风险凭据，交互、取消与结果均须关联正确调用 |
| [src/session/force_stop.rs](crates/host/src/session/force_stop.rs) | `ForceProcess` 请求强停并轮询原进程退出状态 | 供任务、卸载和升级共用，发出终止请求后仍要确认退出 |
| [src/session/clipboard.rs](crates/host/src/session/clipboard.rs) | 通过原有会话收发剪贴板设置请求并管理超时 | 进程代次变化后拒绝写入，不重发超时请求 |
| [src/session/foreground.rs](crates/host/src/session/foreground.rs) | `Handoff` 处理前台交接，`WindowMark` 标记插件窗口 | 校验可见性和句柄复用，失败或中断也要释放界面等待 |
| [src/session/receipts.rs](crates/host/src/session/receipts.rs) | `CompletedCalls` 用近期 ID 和临时 SQLite 检测重复回执 | 仅覆盖当前运行期，单独线程归档，关注饱和与降级 |
| [src/session/script_editor.rs](crates/host/src/session/script_editor.rs) | `EditorStream` 管理脚本编辑器挂载、事件和卸载 | `EditorOutput` 以页面的末片确认为基准，防止新图标快照越过分片保存 |
| [src/session/script_icons.rs](crates/host/src/session/script_icons.rs) | `Transfer` 在首片固定插件已确认的平台历史 | `take_icon_update` 按请求交付净修改，区分无修改和缺少依据 |
| [src/session/tests.rs](crates/host/src/session/tests.rs) | 验证背压、风险复核、取消、终态回执与退出码 | 修改派发、强停或排队语义时对照 |

<a id="host-5"></a>

#### 库文件、目录记录与升级事务（catalog）

`Catalog` 持有平台 SQLite 的访问入口。清单、程序、数据代次和受信选择彼此关联，复制 ZIP 或改一张表都不能代替安装事务。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/catalog.rs](crates/host/src/catalog.rs) | 打开 `Data/Platform/platform.sqlite`，管理 `InstalledPackage`、配置和卸载状态 | 由 `LibraryService` 使用。调整版本或路径须兼顾旧库检查、迁移和运行时取包 |
| [src/catalog/archive.rs](crates/host/src/catalog/archive.rs) | `PackageZip` 解析 ZIP 目录、清单，验证条目和大小 | 远端分段检查与本地暂存共用归档解析，保留路径和体积限制 |
| [src/catalog/package_files.rs](crates/host/src/catalog/package_files.rs) | `stage` 暂存目录或 ZIP，`PinnedProgram` 锁定已验程序 | 负责程序与数据代次路径、受控删除。卸载不得越过受管目录或误删来源 |
| [src/catalog/package_files/retirement.rs](crates/host/src/catalog/package_files/retirement.rs) | `discard_upgraded_program` 逐项校验并回收受管旧程序 | 保护原始来源文件，遇到额外内容、路径异常或占用时保留 |
| [src/catalog/portable_account.rs](crates/host/src/catalog/portable_account.rs) | 复核 Windows 账户与敏感授权 | 不因单项凭据不可读阻止打开整库 |
| [src/catalog/portable_clipboard.rs](crates/host/src/catalog/portable_clipboard.rs) | 库移动后修复受管录屏引用及去重摘要 | 保留外部文件路径和缺失文件记录 |
| [src/catalog/portable.rs](crates/host/src/catalog/portable.rs) | `prepare_command` 分派 `--prepare-portable` 和 `--cleanup-upgraded-plugins` | 分别用于离线预装和当前程序所选资料库的清理，均不启动插件 |
| [src/catalog/official.rs](crates/host/src/catalog/official.rs) | 处理首次随附插件选择，`ReleaseReader` 分段读取候选清单，`stage_github` 暂存下载包 | 检查时每个包最多读 12 块，每块 128 KiB。下载完整 ZIP 后复核大小、SHA-256、插件 ID、版本与兼容性 |
| [src/catalog/debug_updates.rs](crates/host/src/catalog/debug_updates.rs) | `Scanner` 识别更新包并按摘要记录回执和脱敏日志 | Release 同样使用。首次初始化回执表，后续扫描需要查摘要时再连接数据库 |
| [src/catalog/debug_updates/cleanup.rs](crates/host/src/catalog/debug_updates/cleanup.rs) | 核对成功安装记录、ZIP 摘要、在用程序和恢复点 | 公开版回收 `Updates/` 及 `App/Bundled/` 的已安装原件，保留签名索引 |
| [src/catalog/governance.rs](crates/host/src/catalog/governance.rs) | 存取插件设置和运行偏好，`read_secret` 读取受保护值 | 区分普通 JSON 与密封字段，核对授权对应的内容哈希和来源 |
| [src/catalog/upgrade.rs](crates/host/src/catalog/upgrade.rs) | `Operation` 持久化旧版本和候选版本，涵盖提交、回滚和恢复 | 配合 `library/upgrade.rs` 的运行阶段，保留旧进程身份及原启停状态 |
| [src/catalog/upgrade/retirement.rs](crates/host/src/catalog/upgrade/retirement.rs) | `try_retire_programs` 查已提交升级记录并判断旧程序是否仍被引用 | 旧进程、在途操作和主程序恢复点均须核对，保留各代插件数据 |
| [src/catalog/upgrade/grants.rs](crates/host/src/catalog/upgrade/grants.rs) | `replace_installation` 在升级事务内迁移兼容设置和授权 | 按旧安装身份和新声明逐项判断，候选探测不能提前取得敏感值 |
| [src/catalog/process_identity.rs](crates/host/src/catalog/process_identity.rs) | `ProcessIdentity` 记录进程身份并判断是否退出 | 恢复和强停需比对创建时间，避免 PID 复用误判 |
| [src/catalog/snapshot.rs](crates/host/src/catalog/snapshot.rs) | `fingerprint`、`copy_verified` 计算目录摘要并核验复制结果 | 升级数据和迁移整个库使用不同范围，检查备用数据流 |

<a id="host-6"></a>

#### 动作、偏好与历史存储（catalog）

持久化层以目标身份关联动作、命名配置、快捷键与轮盘。显示名可以改变，既有偏好和历史需要稳定标识。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/catalog/panel.rs](crates/host/src/catalog/panel.rs) | `TargetId`、`NamedConfig` 组织命名输入、收藏、用量及脚本映射 | 供面板索引和绑定解析，改输入契约需兼容已存配置 |
| [src/catalog/script_catalog.rs](crates/host/src/catalog/script_catalog.rs) | `ScriptIconEdits` 接收单项外观与历史净修改，`ScriptCatalogCommit` 返回事务结果 | 脚本索引、引用清理、外观和历史一并提交 |
| [src/catalog/entrypoints.rs](crates/host/src/catalog/entrypoints.rs) | `EntrypointPreferences` 读写各目标被关闭的入口 | 缺失记录遵循清单，不能借偏好开启未声明入口 |
| [src/catalog/wheel.rs](crates/host/src/catalog/wheel.rs) | `WheelLayout` 计算场景和槽位的有效绑定与外观 | 写入使用修订号检测冲突，场景覆盖与全局继承须一致 |
| [src/catalog/wheel/scenes.rs](crates/host/src/catalog/wheel/scenes.rs) | `WheelScene`、`WheelApp` 管理场景、应用归属与旧数据迁移 | 保留内置场景规则、应用次序及用户命名 |
| [src/catalog/wheel/slots.rs](crates/host/src/catalog/wheel/slots.rs) | 按槽位读写外观，`save_wheel_slots_with_history` 同步图标历史 | 仅修改指定位置，冲突检测需覆盖受影响槽 |
| [src/catalog/icons.rs](crates/host/src/catalog/icons.rs) | 持久化动作图标偏好、历史和脚本图标 | `sync_scripts` 对齐条目，保留外观继承，在写事务内合并最新历史 |
| [src/catalog/translation_actions.rs](crates/host/src/catalog/translation_actions.rs) | `reconcile_installed` 合并旧 `translation.youdao` 到 `translation.open` 的引用 | Host 和插件可分别升级，迁移需兼容先后顺序 |
| [src/catalog/translation_actions/tests.rs](crates/host/src/catalog/translation_actions/tests.rs) | 验证合并翻译快捷键和入口偏好只执行一次 | 重复启动不应覆盖用户后续选择 |
| [src/catalog/translation_sources.rs](crates/host/src/catalog/translation_sources.rs) | 读写当前安装版本的翻译源设置 | 按已安装清单确认支持的来源，旧版专用插件需先升级 |
| [src/catalog/recording_tool.rs](crates/host/src/catalog/recording_tool.rs) | 读取截图插件的 FFmpeg 配置摘要并保存已确认的程序 | 仅支持可自选 FFmpeg 的录屏版本，使用当前安装的标准数据目录 |
| [src/catalog/ai.rs](crates/host/src/catalog/ai.rs) | `AiConnection` 和 `AiSettings` 管理连接、默认模型、密钥和后台授权 | 后台选择关联插件哈希和来源，界面只需知道密钥状态 |
| [src/catalog/activity.rs](crates/host/src/catalog/activity.rs) | 保存提交、任务终态、反馈许可、风险策略、绑定与诊断 | `record_submission` 到 `observe_executions` 贯穿任务生命周期，区分详情过期与清空历史 |
| [src/catalog/presentation.rs](crates/host/src/catalog/presentation.rs) | 迁移并更新反馈方式与系统通知选择 | `set_feedback_notify` 按插件保存，升级后也须遵循通知默认关闭 |
| [src/catalog/panel_tests.rs](crates/host/src/catalog/panel_tests.rs) | 覆盖风险默认值、反馈撤销、旧面板配置和过期设置 | 检查跨安装替换和旧库迁移边界 |
| [src/catalog/wheel_tests.rs](crates/host/src/catalog/wheel_tests.rs) | 覆盖场景迁移、单槽提交与重新打开数据库 | 检查应用顺序、继承和旧布局能否保留 |

<a id="host-7"></a>

#### 管理线程与动作调度（library）

`LibraryWindow` 通过 `Connection` 发送命令，后台 `Library` 协调存储与会话并发布 `LibraryState`。界面当前看到的目标可能已经变化，提交时需要再次核验。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/library.rs](crates/host/src/library.rs) | `LibraryService` 打开库，`serve` 编排每轮推进、发布、收件与命令分发，`apply` 执行业务命令 | 保持单管理线程，收件等待从轮次计时中扣除，选区查询共用原截止时间 |
| [src/library/catalog_sync.rs](crates/host/src/library/catalog_sync.rs) | 刷新插件目录与偏好，核对导入和升级恢复目标，协调导入与卸载的限次补读 | 待核对的新装插件保持停用。补读不重放写入、启用或页面回执 |
| [src/library/cycle.rs](crates/host/src/library/cycle.rs) | `advance_cycle` 按会话观察并写回历史，推进插件生命周期、运行时、诊断和退出 | `CycleProgress` 分别报告是否有变化、是否需要持续观察。发布后调用 `next_wakeup_in` 重算等待时长 |
| [src/library/completion.rs](crates/host/src/library/completion.rs) | `CompletionTracker` 保护待交接结果，记录直接入口、冻结反馈方案并分配展示序号 | 允许交接后按快照中的记录顺序处理，旧会话成功归档时释放剩余标记 |
| [src/library/dispatch.rs](crates/host/src/library/dispatch.rs) | `dispatch_command` 解包来源、区分控制消息、检查退出期间的准入条件并处理回执 | `CommandOutcome` 告知主循环是否需要发布、跟踪导入、关闭服务或结束系统会话。页面回执与快照分别处理 |
| [src/library/quick_preview.rs](crates/host/src/library/quick_preview.rs) | 检查官方插件、快捷键入口和预览设置，提交 `preview.file` | 路径随本次调用传入，按完成结果的索引请求恢复选中项 |
| [src/library/file_unlocker.rs](crates/host/src/library/file_unlocker.rs) | 核对官方安装和动作契约，绑定选中项、高风险策略与执行编号 | [调用时](crates/host/src/library/runtime.rs)替换输入。[策略变更](crates/host/src/library/activity.rs)与[写入调用帧](crates/host/src/session/dispatch.rs)共用策略锁，撤销未完成调用 |
| [src/library/feedback.rs](crates/host/src/library/feedback.rs) | `FeedbackReceipts` 按执行 ID 和渠道记录回执，管理批次修订、写回和重试期限 | 回执写入失败原因变化时刷新快照。退出时放弃未保存记录前核对完整错误。渠道已投递成功而回执待保存时，禁止重复投递 |
| [src/library/history.rs](crates/host/src/library/history.rs) | `HistoryState` 管理任务和事件读取缓存、详情到期、会话写回重试与已清除记录的过滤 | 手动重试与最终写回各有期限规则。仅过滤发布副本，保留跨插件回传所需的原始结果 |
| [src/library/publication.rs](crates/host/src/library/publication.rs) | 准备任务历史与动作索引，过滤并发布最新平台快照 | 常规构建计时不含投递。开库失败直接发送错误状态，系统结束时跳过历史读取 |
| [src/library/governance.rs](crates/host/src/library/governance.rs) | `DependencyIndex` 解析依赖、能力提供者、可用动作与导入条件 | `UpdateDependencies` 只冻结版本筛选所需的依赖信息，跨插件调用复核公开目标 |
| [src/library/official.rs](crates/host/src/library/official.rs) | `Manager` 协调首次选择、更新源覆盖、检查更新和下载 | `VerifiedContent` 核对本地签名索引。等待退出选择时保留原通道，成功与失败均复核请求归属 |
| [src/library/debug_updates.rs](crates/host/src/library/debug_updates.rs) | `Inbox` 轮询更新目录并将已验证候选送入升级流程 | Release 同样使用。目录缺失可等待，更新投放不承担首次安装 |
| [src/library/stops.rs](crates/host/src/library/stops.rs) | `PendingDisables` 区分排空与等待手动重试，`advance_stops` 协调停用和卸载 | 停用转卸载时只回收一次。强停前复核进程和在途任务，卸载提交后只补读目录与偏好 |
| [src/library/upgrade.rs](crates/host/src/library/upgrade.rs) | `UpgradeFlow` 编排排空旧会话、异步存储、试运行和恢复 | `UpgradePhase` 统一推进与阻塞判定。`StorageJob` 配合目录事务，恢复前核对活动安装，完成后释放流程状态 |
| [src/library/activity.rs](crates/host/src/library/activity.rs) | `request_target` 检查风险与输入，`ActivityState` 保存待展示反馈、任务视图和绑定 | 确认前后重新核验目标，发送 Windows 通知要查询插件开关 |
| [src/library/selection.rs](crates/host/src/library/selection.rs) | `SelectionPermit` 控制选区读取的允许、暂停与撤销 | 绑定或授权变化时重新校验，不在 UI Automation 调用中持锁 |
| [src/library/entrypoints.rs](crates/host/src/library/entrypoints.rs) | 判断动作入口是否生效，`set_entrypoint` 修改用户选择 | 统一清单能力与实例偏好，列表展示和调用均应检查 |
| [src/library/panel.rs](crates/host/src/library/panel.rs) | 构造 `PanelEntry`、排序和上下文，`prepare_target` 准备调用目标 | 面板与绑定共用目标解析，区分显式输入和当前选区 |
| [src/library/wheel.rs](crates/host/src/library/wheel.rs) | `WheelTrigger` 校验手势期间的布局、绑定、安装和动作契约 | 处理布局及单槽保存冲突，旧手势不应误执行替换后的目标 |
| [src/library/icons.rs](crates/host/src/library/icons.rs) | `set_icon` 保存动作外观，`set_icon_favorite` 按图标 ID 设置收藏状态 | 在最新历史上应用单项修改，未变化时跳过历史写入 |
| [src/library/clipboard.rs](crates/host/src/library/clipboard.rs) | 核对剪贴板设置请求的安装身份和运行状态 | 支持按需启动，读取设置不授予后台权限 |
| [src/library/ai_settings.rs](crates/host/src/library/ai_settings.rs) | `AiSettingsCommand` 处理平台 AI 配置及错误提示 | 调用目录持久化，运行期许可在 `runtime/ai.rs` 检查 |
| [src/library/diagnostics.rs](crates/host/src/library/diagnostics.rs) | `Diagnostics` 汇总会话错误、实际退出码和 Host 诊断 | 处理写锁后的重试，清历史时同步丢弃待写入项 |
| [src/library/exit.rs](crates/host/src/library/exit.rs) | `ExitControl` 管理退出阶段、反馈展示确认与放弃决定，`advance_exit` 核实会话和升级状态 | 放弃前复核完整错误和退出条件。区分普通退出、强停和系统结束会话的时间约束 |
| [src/library/panel_tests.rs](crates/host/src/library/panel_tests.rs) | 验证目标身份、授权撤销、大量命名实例及脚本入口 | 覆盖列表生成到提交期间安装或策略变化 |
| [src/library/panel_tests/entrypoint_tests.rs](crates/host/src/library/panel_tests/entrypoint_tests.rs) | 验证清单入口限制和命名配置之间的偏好隔离 | 关闭入口时仍需保留已存绑定 |
| [src/library/wheel_tests.rs](crates/host/src/library/wheel_tests.rs) | 验证旧布局冲突、风险拒绝、轮盘执行与任务收尾 | 包含真实示例进程路径和数据库写锁场景 |

<a id="host-8"></a>

#### 运行时、脚本与内置 AI（library/runtime）

运行时在允许调用的前提下调度会话，并将脚本、模型请求与原始执行关联。脚本编辑和脚本执行使用不同消息。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/library/runtime.rs](crates/host/src/library/runtime.rs) | `Coordinator` 管理执行路由，`RuntimeState` 保存运行选择和暂停状态 | `invoke_traced` 跟踪调用，运行时推进分别判断可重启会话和待写暂停 |
| [src/library/runtime/recovery.rs](crates/host/src/library/runtime/recovery.rs) | `RecoveryState` 管理同一安装内容的恢复预算、暂停决定和运行代重试 | 依赖归档与升级登记前核对旧代，历史和后继准备成功后才计入重启次数 |
| [src/library/runtime/scripts.rs](crates/host/src/library/runtime/scripts.rs) | `ScriptRoutes` 校验已保存脚本、确认执行并同步索引及图标 | 对齐脚本修订和管理状态，保留动作库的绑定关系 |
| [src/library/runtime/script_editor.rs](crates/host/src/library/runtime/script_editor.rs) | `Editor` 和 `RunTicket` 处理编辑器挂载、确认与试运行 | 连接脚本会话和内嵌页，校验一次性运行许可 |
| [src/library/runtime/ai.rs](crates/host/src/library/runtime/ai.rs) | `Routes` 处理模型调用准入、确认、调度、取消与任务结束 | 按调用来源核对前台同意和后台授权，避免把启用服务视为同意 |
| [src/library/runtime/ai/transport.rs](crates/host/src/library/runtime/ai/transport.rs) | `Worker` 托管请求执行，`Task` 提供取消和事件接收 | 管理线程轮询 `Event`，回收任务需停止上游工作 |
| [src/library/runtime/ai/transport/upstream.rs](crates/host/src/library/runtime/ai/transport/upstream.rs) | 构造 HTTP 请求、连接上游并读取数据块 | `Failure` 区分失败阶段，连接、空闲和总耗时分别受限 |
| [src/library/runtime/ai/transport/response.rs](crates/host/src/library/runtime/ai/transport/response.rs) | `Sse` 解析流式增量，`complete` 处理完整结果 | 限制事件和最终结果体积，识别中断与结束原因 |
| [src/library/runtime/tests.rs](crates/host/src/library/runtime/tests.rs) | 验证启动映像、后台策略、AI 隐私与恢复流程 | 含写锁竞争下的停用、卸载、升级和回滚用例 |

<a id="host-9"></a>

#### Windows 集成与输入上下文（desktop）

桌面层将 Windows 消息转换为面板、轮盘、快捷键等入口事件。触发时记录的窗口身份、选区和用户输入可能在异步等待中失效。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/desktop.rs](crates/host/src/desktop.rs) | `Desktop` 管理托盘、全局键位、提示窗口和关闭策略 | 托盘与 GPUI 窗口共用主程序图标资源 1。随主窗与库状态同步，处理注册失败、任务栏恢复和系统结束会话 |
| [src/desktop/preferences.rs](crates/host/src/desktop/preferences.rs) | `Preferences` 管理导航键、关闭模式和首页排序 | 迁移旧键位并探测系统冲突，插件绑定另见动作目录 |
| [src/desktop/preferences/blacklist.rs](crates/host/src/desktop/preferences/blacklist.rs) | `AppRule` 校验进程名并编解码 `BlockedEntries` | 各入口独立保存暂停选择，和运行时黑名单保持对应 |
| [src/desktop/blacklist.rs](crates/host/src/desktop/blacklist.rs) | `Snapshot` 匹配目标进程和暂停规则 | 前台切换与偏好更新都要刷新，分别判断轮盘和热键 |
| [src/desktop/hotkey.rs](crates/host/src/desktop/hotkey.rs) | `Press` 关联 `WM_HOTKEY` 与按键前的前台窗口 | 记录 PID、窗口和选区时间戳，避免把随后激活的窗口当作来源 |
| [src/desktop/shortcut_capture.rs](crates/host/src/desktop/shortcut_capture.rs) | `ShortcutCapture` 录制快捷键或应用组合键 | 处理取消、按键释放和钩子回收，避免录制时执行已绑定动作 |
| [src/desktop/panel_activation.rs](crates/host/src/desktop/panel_activation.rs) | `PanelActivation` 管理唤起顺序、来源、焦点和最新请求 | 托盘与快捷键都要复核黑名单、前台路径及是否已被新请求替代 |
| [src/desktop/context.rs](crates/host/src/desktop/context.rs) | `SelectionPlan` 统一面板、轮盘和快捷键的选区请求 | 固定触发来源，文件和文字共享采集时限。文件许可不授予取词权限 |
| [src/desktop/context/copy.rs](crates/host/src/desktop/context/copy.rs) | 协调可选的模拟复制 | 在原窗口仍有焦点时复核动作、许可和选区，每次触发最多请求一次 |
| [src/desktop/context/copy/clipboard.rs](crates/host/src/desktop/context/copy/clipboard.rs) | 在内存中备份和恢复剪贴板 | 复核序号和所有者，只接收本次授权的文字或文件组 |
| [src/desktop/context/copy/history.rs](crates/host/src/desktop/context/copy/history.rs) | 与官方剪贴板历史会话协商暂时排除 | 按请求和安装身份确认，不传递内容 |
| [src/desktop/context/text.rs](crates/host/src/desktop/context/text.rs) | 按焦点、文档、文本容器或拖选位置查找文字 | 只取单段选区，取词前后复核来源、授权、密码保护和选区 |
| [src/desktop/context/files.rs](crates/host/src/desktop/context/files.rs) | 选择文件来源，保留原视图和完整路径列表 | 原视图重复读取，提交时再次核对，不混用不同来源 |
| [src/desktop/context/items.rs](crates/host/src/desktop/context/items.rs) | 通过 UI Automation 读取列表、树和表格的选中项 | 核对焦点、窗口、所属列表和完整路径，不拼接名称 |
| [src/desktop/context/tests.rs](crates/host/src/desktop/context/tests.rs) | 用原生编辑框验证选区读取次数、遮蔽与撤销 | 也验证托盘菜单关闭或手势替换后释放旧请求 |
| [src/desktop/selection.rs](crates/host/src/desktop/selection.rs) | `Stamp`、`TrayWatch` 观察输入修订、焦点和原生选区 | 托盘临时获焦和源应用真正改变选区需区别处理 |
| [src/desktop/file_preview.rs](crates/host/src/desktop/file_preview.rs) | 维护空格触发候选和后台查询队列 | 键盘钩子检查焦点、按键状态和输入修订，Shell 查询交给工作线程 |
| [src/desktop/file_preview/native.rs](crates/host/src/desktop/file_preview/native.rs) | 用本次按键的系统热键消息发起预览前台交接 | 仅确认单选后短暂注册，核对消息、来源与会话，收到、松开或超时即注销 |
| [src/desktop/file_preview/shell.rs](crates/host/src/desktop/file_preview/shell.rs) | 核对桌面或资源管理器中的单选文件，按当前视图顺序取相邻项 | 排除网络、占位和重解析路径，关闭时复核原选中项和目标位置 |
| [src/desktop/file_preview/shell/selection.rs](crates/host/src/desktop/file_preview/shell/selection.rs) | 快速预览读取单选位置和文件路径，文件解锁器复核原视图中的多选项 | 单选回退时核对路径。多选不附带相邻文件，超限或读数不一致时返回空 |
| [src/desktop/foreground.rs](crates/host/src/desktop/foreground.rs) | `Source`、`Previous`、`Peer` 跟踪来源窗口和前台授权 | 连接面板、确认框、轮盘与插件交接，失焦或取消必须中止 |
| [src/desktop/foreground/observe.rs](crates/host/src/desktop/foreground/observe.rs) | `Observer` 记录前台事件及时间戳 | 为调用方判断期间是否切换窗口提供证据 |
| [src/desktop/foreground/observe/marker.rs](crates/host/src/desktop/foreground/observe/marker.rs) | `Marker` 发送专用 WinEvent，`sync_chord_history` 等待确认 | 同一观察回调先处理先前事件，再校验键入目标 |
| [src/desktop/foreground/target.rs](crates/host/src/desktop/foreground/target.rs) | `ForegroundTarget` 固定触发窗口和来源表面 | 管理托盘、热键等入口的捕获、释放和目标检查 |
| [src/desktop/foreground/topmost.rs](crates/host/src/desktop/foreground/topmost.rs) | `toggle_topmost` 切换前台窗口置顶并回读状态 | 三类入口共用一个受管置顶，替换前先核实旧窗口 |
| [src/desktop/foreground/topmost/ownership.rs](crates/host/src/desktop/foreground/topmost/ownership.rs) | `Pin` 在窗口属性上记录当前用户的置顶归属 | 跨 Host 重启仍可识别，不能把复用的窗口句柄当作原目标 |
| [src/desktop/interaction.rs](crates/host/src/desktop/interaction.rs) | `Lease` 绑定单次桌面交互，`Origin` 跟踪临时界面 | 占用期间抑制轮盘与被动提示，调用异常也要释放 |
| [src/desktop/clipboard.rs](crates/host/src/desktop/clipboard.rs) | `copy_result` 向 Windows 剪贴板写入 Unicode 文本 | 区分无法打开与清空后写入失败，影响用户反馈 |
| [src/desktop/paste.rs](crates/host/src/desktop/paste.rs) | `Target` 固定回贴窗口，`paste` 核验前台和剪贴板状态 | 不能向已替换窗口或过期剪贴板目标发送粘贴 |
| [src/desktop/paste/chord.rs](crates/host/src/desktop/paste/chord.rs) | `send_chord` 构造组合键批次并核验输入回执 | 关注修饰键释放顺序、部分送达与临时钩子生命周期 |

<a id="host-10"></a>

#### 右键轮盘与原生绘制（desktop/wheel）

钩子负责判定手势，渲染线程独占窗口与图形资源。短右键需要保留原应用的点击语义，选中动作则交回管理线程再验绑定。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/desktop/wheel.rs](crates/host/src/desktop/wheel.rs) | `Driver` 启停轮盘，`DriverState` 跟踪手势、场景及渲染回信 | 连接输入、预热和 `dispatch_worker`，黑名单变化可终止当前手势 |
| [src/desktop/wheel/input.rs](crates/host/src/desktop/wheel/input.rs) | `mouse_hook` 区分物理输入与回放，处理按下、移动、松开及取消 | 避免自身注入事件重新触发手势，非目标事件应放行 |
| [src/desktop/wheel/elevated.rs](crates/host/src/desktop/wheel/elevated.rs) | 管理高权限窗口兼容的辅助进程和消息协议 | 默认关闭。开启兼容的冷启动期间，握手成功或失败后再下发首次预热。授权取消、断开和停用时保留普通轮盘 |
| [src/desktop/wheel/elevated/transport.rs](crates/host/src/desktop/wheel/elevated/transport.rs) | 请求 Windows 授权并建立进程间通道 | 同一 EXE 的 `--wheel-helper` 入口独立于平台单实例和数据库 |
| [src/desktop/wheel/elevated/helper.rs](crates/host/src/desktop/wheel/elevated/helper.rs) | 在可核验的管理员前台窗口处理右键手势与短按 | 握手限时。主线程同时等待 Host、通信线程和消息，失联后卸载钩子。动作仍由普通权限的 Host 调度 |
| [src/desktop/wheel/geometry.rs](crates/host/src/desktop/wheel/geometry.rs) | `Geometry` 和 `Phase` 计算屏内放置、命中、阈值及盘心滚动 | 使用起手屏工作区与实际 DPI，边缘留出盘外拖动空间 |
| [src/desktop/wheel/shell.rs](crates/host/src/desktop/wheel/shell.rs) | `ShellMonitor` 后台判定系统界面、托盘与通知状态 | 钩子读取有时效的状态，必要时保留系统原有右键行为 |
| [src/desktop/wheel/target.rs](crates/host/src/desktop/wheel/target.rs) | `Target` 验证命中窗口、进程完整性、黑名单和接收者 | 回放前复核所属进程与窗口，区分桌面、文件管理器等场景 |
| [src/desktop/wheel/target/tests.rs](crates/host/src/desktop/wheel/target/tests.rs) | 构造跨进程父子窗口验证鼠标接收身份 | 子窗口的输入归属不能简单取根窗口进程 |
| [src/desktop/wheel/replay.rs](crates/host/src/desktop/wheel/replay.rs) | `Click` 保存按下和释放端点，提交普通或定向右键 | 新输入优先于延迟回放，部分送达只能补救缺失事件 |
| [src/desktop/wheel/replay/tokens.rs](crates/host/src/desktop/wheel/replay/tokens.rs) | `Tags` 跟踪按键对、移动和修复事件标记 | 供钩子识别回放来源，防止旧回执占用新点击 |
| [src/desktop/wheel/replay/tests.rs](crates/host/src/desktop/wheel/replay/tests.rs) | 覆盖微移、回调缺失、部分注入、定向修复及退出 | 检查补救不会覆盖用户新输入或释放后续手势的按键 |
| [src/desktop/wheel/bridge.rs](crates/host/src/desktop/wheel/bridge.rs) | `channel` 为输入与绘制提供单向消息桥 | 只有接收端处理 Win32 消息，注意两侧关闭顺序 |
| [src/desktop/wheel/renderer.rs](crates/host/src/desktop/wheel/renderer.rs) | `Renderer` 消费 `Request`、合并指针变化并返回 `Reply` | 独占绘制资源，取消或刷新不能重现过期轮盘 |
| [src/desktop/wheel/overlay.rs](crates/host/src/desktop/wheel/overlay.rs) | `Canvas` 创建、显示、切换及隐藏原生浮层 | 按 `Frame` 呈现材质和内容，向驱动确认可见状态 |
| [src/desktop/wheel/overlay/cache.rs](crates/host/src/desktop/wheel/overlay/cache.rs) | `Cache` 缓存底板和选中态差分像素 | 按场景和外观失效，使用预乘像素替换避免文字边缘重复混色 |
| [src/desktop/wheel/overlay/labels.rs](crates/host/src/desktop/wheel/overlay/labels.rs) | `Caption` 绘制扇区、中心文字和图标 | 留意槽位内容与中心预览同步、文字合成和边界 |
| [src/desktop/wheel/overlay/motion.rs](crates/host/src/desktop/wheel/overlay/motion.rs) | `MarkerMotion` 读取盘内弧长进度，采样盘外方向动画 | 盘内按 `Geometry::hit_with_progress` 返回的距离进度绘制，盘外动画遵循系统偏好 |
| [src/desktop/wheel/overlay/prewarm.rs](crates/host/src/desktop/wheel/overlay/prewarm.rs) | `Warmup` 排队预备显示器、材质和像素资源 | 仅在渲染循环空闲时推进，环境变化应重建待办 |
| [src/desktop/wheel/overlay/raster.rs](crates/host/src/desktop/wheel/overlay/raster.rs) | `Wheel`、`Marker` 采样扇区、填色和方向短弧 | 抗锯齿与标记位置依赖几何和像素覆盖 |
| [src/desktop/wheel/performance.rs](crates/host/src/desktop/wheel/performance.rs) | `Sample` 记录进程最初三次越过手势阈值时的性能 | 关联输入和绘制阶段，测量路径不做文件 I/O |
| [src/desktop/wheel/diagnostics.rs](crates/host/src/desktop/wheel/diagnostics.rs) | `Reporter` 在钩子之外写诊断、轮换日志及发送提示 | 队列饱和也不能因记录故障阻塞输入 |
| [src/desktop/wheel/timing.rs](crates/host/src/desktop/wheel/timing.rs) | `Guard` 记录可选的右键到菜单事件时序 | 由 `LESPORTAL_RIGHT_CLICK_TRACE=1` 开启，和常规错误诊断分开 |

<a id="host-11"></a>

#### 主窗、平台设置与反馈（library_ui）

`LibraryWindow` 负责接收快照、协调页面及临时交互。常规控件复用共享库，窗口内弹窗、独立命令浮窗和无焦点提示各有入口。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/library_ui.rs](crates/host/src/library_ui.rs) | `LibraryWindow` 初始化、同步桌面状态、分发命令及处理卸载确认 | 持有页面与编辑状态，提交时检查选中的安装是否仍有效 |
| [src/library_ui/smart_search.rs](crates/host/src/library_ui/smart_search.rs) | 管理引擎单选、自定义网址校验、本地预览与草稿 | 沿用 `engine` 字符串，保存前复核安装身份，错误保留编辑内容 |
| [src/library_ui/shell.rs](crates/host/src/library_ui/shell.rs) | `ShellPage` 定义路由，`sidebar_layout` 计算侧栏，`shell_page` 装配内容 | 新增页面应同步导航、标题、离页保护和窄窗布局 |
| [src/library_ui/shell/settings.rs](crates/host/src/library_ui/shell/settings.rs) | `SettingsLayout` 布置窗口、主题、材质及设置子页入口 | 按可用宽度和文字倍率决定是否堆叠控件 |
| [src/library_ui/platform.rs](crates/host/src/library_ui/platform.rs) | `Platform` 协调路径选择、提示、确认和重启 | 存储切换与程序更新共用重启限制，取消时清理暂存选择 |
| [src/library_ui/platform/storage.rs](crates/host/src/library_ui/platform/storage.rs) | `profile_card` 展示程序目录或自定义位置、切换与迁移选项 | 提交前检查是否支持切换，确认后由安装层执行 |
| [src/library_ui/platform/update.rs](crates/host/src/library_ui/platform/update.rs) | `about_page` 展示版本、检查更新、重启和恢复选项 | 只面向主程序更新，进度和错误来自 `host_update` |
| [src/library_ui/desktop_settings.rs](crates/host/src/library_ui/desktop_settings.rs) | `DesktopSettings` 管理面板唤起键、导航、排序与关闭模式 | 保存偏好后同步桌面注册，录制期间处理失焦和取消 |
| [src/library_ui/app_blacklist.rs](crates/host/src/library_ui/app_blacklist.rs) | `BlacklistPage` 管理各应用的暂停规则 | 按搜索结果和已保存的屏蔽范围分组计数。添加成功后清除筛选，原有三项勾选仍分别保存 |
| [src/library_ui/app_blacklist/add.rs](crates/host/src/library_ui/app_blacklist/add.rs) | `AddForm` 批量选择并添加应用 | 复用应用选择器，等待提交结果后再结束编辑 |
| [src/library_ui/app_picker.rs](crates/host/src/library_ui/app_picker.rs) | `AppPicker` 展示应用候选、图标和选择状态 | 黑名单与轮盘场景共用，候选数据由 `AppCatalog` 提供 |
| [src/library_ui/app_picker/apps.rs](crates/host/src/library_ui/app_picker/apps.rs) | `discover` 从窗口及注册表收集应用候选和版本描述 | 按应用标识去重，不能仅凭友好名称关联规则 |
| [src/library_ui/ai_settings.rs](crates/host/src/library_ui/ai_settings.rs) | `AiEditor` 处理连接、默认模型、测试及后台授权界面 | 服务总开关和按插件授权独立，提交后核对保存结果 |
| [src/library_ui/ai_settings/connections.rs](crates/host/src/library_ui/ai_settings/connections.rs) | 紧凑连接列表、缺项操作和更多菜单 | 默认连接优先，按连接修订复核操作对象 |
| [src/library_ui/ai_settings/confirm.rs](crates/host/src/library_ui/ai_settings/confirm.rs) | 连接删除、AI 服务和智能搜索的草稿离开确认 | 确认后再次核对连接或编辑器身份和目标页面 |
| [src/library_ui/activity.rs](crates/host/src/library_ui/activity.rs) | `task_center` 展示任务、风险确认、输出及退出决策 | 连接活动命令与任务详情，错误按执行 ID 定位 |
| [src/library_ui/activity/filters.rs](crates/host/src/library_ui/activity/filters.rs) | 任务来源、状态筛选、诊断选项和历史清理入口 | 反馈失败按来源分页，其余状态缩小历史快照 |
| [src/library_ui/activity/rows.rs](crates/host/src/library_ui/activity/rows.rs) | 任务行、诊断展开和操作区 | 执行状态与反馈和文件写入结果分别展示 |
| [src/library_ui/activity/clear_history.rs](crates/host/src/library_ui/activity/clear_history.rs) | 清理历史的共享模态、取消、范围失效与确认 | 提交和执行前都按 `history_clear_target` 复核范围 |
| [src/library_ui/task_files.rs](crates/host/src/library_ui/task_files.rs) | 选择目录、导出报告、保存任务结果、定位文件 | 按页面、目标和请求接收专用回执，重试尊重原登记目录 |
| [src/library_ui/feedback.rs](crates/host/src/library_ui/feedback.rs) | `AppearanceWrites` 保存外观，`ResultWindow` 负责反馈、复制与重试 | 启动主题初始化和结果窗口都经过此处，重试时检查结果有效期 |
| [src/library_ui/feedback/tasks.rs](crates/host/src/library_ui/feedback/tasks.rs) | 按执行 ID 和投递渠道记录失败，维护当前展开项与复制提示 | 切页、筛选和展开变化使旧请求失效，临时访问失败保留结果 |
| [src/library_ui/form_feedback.rs](crates/host/src/library_ui/form_feedback.rs) | 表单发送与回执分配、设置生效时间及导入提示 | 以请求序号确认完成，弹窗释放后转交仍匹配的对象，避免页首重复 |
| [src/library_ui/page_edits.rs](crates/host/src/library_ui/page_edits.rs) | 管理独立字段的冲突、回执和延迟进度 | 同一字段等确认快照再解锁，离页隔离旧错误，相同文案不合并 |
| [src/library_ui/topmost_hint.rs](crates/host/src/library_ui/topmost_hint.rs) | `HintKey` 按来源与原因分组，`PanelFailure` 在面板和桌面之间交接一次失败 | 使用稳定的入口分类，核对系统通知偏好、执行 ID 和实际呈现 |
| [src/library_ui/topmost_hint/queue.rs](crates/host/src/library_ui/topmost_hint/queue.rs) | 一次只显示一条[桌面短提示](docs/03_界面与交互规范/共享组件与交互规范.md#桌面短提示)，截图前同步撤下 | 检查合并、有效期、容量、失败回执和任务页摘要 |
| [src/library_ui/modal.rs](crates/host/src/library_ui/modal.rs) · [modal/editor.rs](crates/host/src/library_ui/modal/editor.rs) · [modal/exit.rs](crates/host/src/library_ui/modal/exit.rs) | `Modal`、`open_editor` 和 `open_confirm` 统一[关闭与草稿保护](docs/03_界面与交互规范/共享组件与交互规范.md#主窗弹窗关闭与草稿保护)和[弹窗动效](docs/03_界面与交互规范/共享组件与交互规范.md#主窗弹窗动效) | 核对标题提示、内层选择器和提交中的关闭限制，按弹窗 ID 关闭后恢复焦点或跳转 |
| [src/library_ui/key_hint.rs](crates/host/src/library_ui/key_hint.rs) | `keycap` 生成按键提示 | 只展示按键，导航与执行由相应页面处理 |
| [src/library_ui/shortcut_recording.rs](crates/host/src/library_ui/shortcut_recording.rs) | `ShortcutRecording` 关联焦点、底层捕获和结果订阅 | 由获焦按钮持有，失焦或结束时回收 |

<a id="host-12"></a>

#### 插件管理与专属设置（library_ui）

已安装列表、插件详情和侧栏设置页共享同一份库快照。版本变动、草稿和待卸载状态会影响页面可操作性。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/library_ui/manager.rs](crates/host/src/library_ui/manager.rs) | `ManagerList` 协调插件管理页、导入菜单和目标定位 | 根据插件能力决定是否显示专属设置，窄窗可堆叠控件 |
| [src/library_ui/manager/list.rs](crates/host/src/library_ui/manager/list.rs) | `installed_list` 组织已安装列表、搜索、排序及待办 | 「查看失败项」须能找回筛选外的失败行，重试期间保留待处理操作入口 |
| [src/library_ui/manager/row.rs](crates/host/src/library_ui/manager/row.rs) | 已安装行组合启停开关与 `RowAction` 详情、升级及卸载操作 | 主体、开关、更多菜单有独立点击区，执行时复核安装及草稿 |
| [src/library_ui/manager/update_source.rs](crates/host/src/library_ui/manager/update_source.rs) | `SourceForm` 显示默认源，保存或清除单个插件的 GitHub 仓库地址 | 复核安装身份，按页面请求编号确认保存结果 |
| [src/library_ui/manager/status.rs](crates/host/src/library_ui/manager/status.rs) | `Availability`、`Summary` 归纳依赖、可用性和待处理问题 | 列表与专属设置页共享状态口径 |
| [src/library_ui/manager/maintenance.rs](crates/host/src/library_ui/manager/maintenance.rs) | `maintenance_entries` 展示恢复失败等维护入口 | 即使没有已安装行，也应允许重试恢复 |
| [src/library_ui/manager/records.rs](crates/host/src/library_ui/manager/records.rs) | `manager_retained` 列出卸载后保留数据的项目 | 通过手动导入重新安装，核对同 ID 的兼容配置 |
| [src/library_ui/official.rs](crates/host/src/library_ui/official.rs) | 提供首次启用选择、检查更新、失败汇总和批量更新入口 | 保留首次勾选状态。批量总数含筛选外插件，异步下载交给管理线程 |
| [src/library_ui/detail.rs](crates/host/src/library_ui/detail.rs) | `InfoTab`、`PluginInfo` 组织概览、能力、运行与诊断 | 概况先列可用状态，动作选择器与并发策略相邻。退场沿用最后有效的插件信息，跳转前重新核对目标 |
| [src/library_ui/plugin_settings_header.rs](crates/host/src/library_ui/plugin_settings_header.rs) | `Installation` 校验页面所指安装，提供页头开关及操作 | 切换版本或存在草稿时重新判断操作资格 |
| [src/library_ui/plugin_settings_body.rs](crates/host/src/library_ui/plugin_settings_body.rs) | `plugin_settings_body` 组合插件设置、智能搜索表单、面板提示和翻译源 | 按当前安装清单选择可编辑项 |
| [src/library_ui/clipboard_settings.rs](crates/host/src/library_ui/clipboard_settings.rs) | 显示实际记录状态、回贴偏好和历史占用，区分未固定项清理与清空全部 | 仅在当前安装和会话内接收偏好与统计，不传历史正文 |
| [src/library_ui/recording_settings.rs](crates/host/src/library_ui/recording_settings.rs) | 供截图插件详情和设置页共用，选择、检测并确认录屏程序 | 比较路径、版本和文件摘要。按选择来源保护草稿，详情切换标签后仍需核对 |
| [src/library_ui/governance.rs](crates/host/src/library_ui/governance.rs) | `SettingEditor` 展示清单声明的设置字段并跟踪提交 | 区分字段编辑态与保存结果，敏感项由目录层处理 |
| [src/library_ui/runtime.rs](crates/host/src/library_ui/runtime.rs) | `runtime_controls`、`runtime_diagnostics` 显示后台服务和运行状态 | 依据角色和会话阶段判断可用动作，保留暂停和故障信息 |
| [src/library_ui/upgrade.rs](crates/host/src/library_ui/upgrade.rs) | `upgrade_panel` 显示版本切换进度、取消与强停 | 根据阶段开放操作，不能将强停视作立即升级成功 |
| [src/library_ui/script_settings.rs](crates/host/src/library_ui/script_settings.rs) | `Mount` 挂载脚本编辑器，`Leave` 保护未保存草稿 | 通过运行时编辑通路保存或试运行，入口偏好归动作库 |

<a id="host-13"></a>

#### 动作库与命令面板（library_ui）

动作库管理入口和绑定。浮窗依据候选索引进行搜索、编辑与提交，插件页可以共享索引但不共用输入状态。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/library_ui/action_catalog.rs](crates/host/src/library_ui/action_catalog.rs) | `ActionCatalog` 管理搜索、配置折叠、选择和虚拟列表 | 待处理数跟随搜索和插件范围，筛选直接显示命中项，插件跳转按目标身份展开并定位 |
| [src/library_ui/action_catalog/entries.rs](crates/host/src/library_ui/action_catalog/entries.rs) | `Entry`、`Slots` 汇总动作、快捷键、收藏与轮盘位置 | 保留无有效目标的旧绑定，方便定位问题 |
| [src/library_ui/action_catalog/detail.rs](crates/host/src/library_ui/action_catalog/detail.rs) | `catalog_detail` 展示触发入口和高级选项 | 将目标修改交给相应命令，避免只更新列表展示 |
| [src/library_ui/action_catalog/shortcut.rs](crates/host/src/library_ui/action_catalog/shortcut.rs) | `ShortcutEditor` 录制、校验和更改快捷键 | 核对当前绑定与动作契约，失败时保留可重试的草稿 |
| [src/library_ui/action_catalog/wheel.rs](crates/host/src/library_ui/action_catalog/wheel.rs) · [wheel/picker.rs](crates/host/src/library_ui/action_catalog/wheel/picker.rs) | `WheelForm` 查看直接绑定并带入当前动作选择空位 | 使用场景 ID 和打开时的轮盘快照，保护继承与已占用位置 |
| [src/library_ui/action_catalog/delete.rs](crates/host/src/library_ui/action_catalog/delete.rs) | `DeleteConfig` 确认待删配置、关联快捷键和轮盘格 | 提交前检查安装、配置与绑定，失败在对应配置旁显示 |
| [src/library_ui/action_catalog/icon_editor.rs](crates/host/src/library_ui/action_catalog/icon_editor.rs) | `IconEditor` 接收图标选择事件并保存覆盖 | 复用共享图标控件，区分默认值、收藏和本层修改 |
| [src/library_ui/icon_favorites.rs](crates/host/src/library_ui/icon_favorites.rs) | 主窗口代动作库和轮盘管理图标收藏回执 | 依据确认快照结算，重新叠加待确认操作，按选择器实例隔离错误 |
| [src/library_ui/plugin_actions.rs](crates/host/src/library_ui/plugin_actions.rs) | `TargetEdits` 管理收藏、入口和快捷键等目标修改 | 按目标跟踪保存回执和注册错误 |
| [src/library_ui/config_shortcuts.rs](crates/host/src/library_ui/config_shortcuts.rs) | `named_config_page` 计算命名配置的分页范围和翻页控件 | 每页 25 条，删除项目后将页码限制在有效范围 |
| [src/library_ui/panel_home.rs](crates/host/src/library_ui/panel_home.rs) | `PanelHome` 缓存候选索引 | 按 `panel_index_changed` 判定重建，避免提示和浮窗重复计算 |
| [src/library_ui/palette.rs](crates/host/src/library_ui/palette.rs) | `Palette` 排序搜索、键盘选择、菜单编辑及提交，`build_index` 生成候选 | 区分命令与文本候选身份，提交前检查过期及上下文 |
| [src/library_ui/palette/activation.rs](crates/host/src/library_ui/palette/activation.rs) | `Layer` 临时调整浮窗层级，`begin_activation` 确认前台状态 | 处理复用窗口和唤起超时，失败记入平台诊断 |
| [src/library_ui/palette/editor.rs](crates/host/src/library_ui/palette/editor.rs) | `Editor`、`FieldMode` 构造参数编辑器并解析字段值 | 按声明输入类型转换，兼顾命名配置的编辑 |
| [src/library_ui/palette/icons.rs](crates/host/src/library_ui/palette/icons.rs) | 解析插件、动作和目标图标以及缺失占位 | 面板与主窗复用，注意用户覆盖、默认值及继承顺序 |
| [src/library_ui/palette/motion.rs](crates/host/src/library_ui/palette/motion.rs) | `SelectionMotion` 计算选中高亮的过渡位置 | 结合结果移动与当前布局采样，选择身份仍由面板管理 |
| [src/library_ui/palette/operations.rs](crates/host/src/library_ui/palette/operations.rs) | 按自动滚动后的行位置定位更多操作菜单，展示快捷键状态 | 右键和菜单键共用操作及录制流程，菜单外点击不触发动作 |
| [src/library_ui/palette/placement.rs](crates/host/src/library_ui/palette/placement.rs) | 按指针所在屏幕工作区和 DPI 定位，按内容调整高度 | 激活前完成定位，单次搜索保持已展开的行数 |
| [src/library_ui/palette/result_list.rs](crates/host/src/library_ui/palette/result_list.rs) | 虚拟列表绘制、点击和右键操作 | 结果整行响应，保留滚动和键盘导航 |
| [src/library_ui/palette/result_row.rs](crates/host/src/library_ui/palette/result_row.rs) | `prepare_titles` 消除重名歧义，`result_row` 绘制匹配与收藏状态 | 全索引阶段生成标题，行高与虚拟列表测量同步 |
| [src/library_ui/palette/surface.rs](crates/host/src/library_ui/palette/surface.rs) | 搜索栏、清空按钮、焦点线与结果区 | 拖动区避开清空按钮，小窗口限制多行输入高度 |
| [src/library_ui/palette/text_entry.rs](crates/host/src/library_ui/palette/text_entry.rs) | `TextEntry` 处理单行、段落、输入法组合与清空 | 声明文本路由时，在首次多行粘贴丢失换行前切换控件 |

<a id="host-14"></a>

#### 轮盘配置页（library_ui）

这里处理布局编辑与预览。运行时右键输入和实际浮层位于 `desktop/wheel`，两边都要遵循相同的槽位与场景规则。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [src/library_ui/wheel_preview.rs](crates/host/src/library_ui/wheel_preview.rs) | `Overview` 组织场景列表、选中状态、预览和槽位定位 | 保存或删除场景后按新布局恢复选择 |
| [src/library_ui/wheel_preview/scenes.rs](crates/host/src/library_ui/wheel_preview/scenes.rs) | 场景分组、程序匹配、盘面标题和空态 | 检索同时覆盖场景名、程序名与进程文件名 |
| [src/library_ui/wheel_preview/delete.rs](crates/host/src/library_ui/wheel_preview/delete.rs) | 确认删除范围与独立设置数量 | 确认期间场景或布局修订变化后阻止删除 |
| [src/library_ui/wheel_preview/drop_dialog.rs](crates/host/src/library_ui/wheel_preview/drop_dialog.rs) | `Placement` 区分拖放复制、移动和交换 | 保存时复核源格和目标格，拖放不计入最近使用的图标 |
| [src/library_ui/wheel_board.rs](crates/host/src/library_ui/wheel_board.rs) | `BoardEvent` 和 `Press` 跟踪配置盘选择与拖放 | 按下时保留布局快照，松开后连同作用域交给编辑界面 |
| [src/library_ui/wheel_board/scene.rs](crates/host/src/library_ui/wheel_board/scene.rs) | `Disk`、`render_scene_board` 布局配置盘并处理命中 | 指针坐标与扇区绘制须使用同一几何 |
| [src/library_ui/wheel_board/slots.rs](crates/host/src/library_ui/wheel_board/slots.rs) | `SlotInfo` 解析槽位名称、位置和不可用说明 | 按布局继承和目标可用性生成预览数据 |
| [src/library_ui/wheel_scene_form.rs](crates/host/src/library_ui/wheel_scene_form.rs) | `SceneForm` 管理场景名称与关联应用 | 使用共享应用选择，保存后同步场景列表 |
| [src/library_ui/slot_editor.rs](crates/host/src/library_ui/slot_editor.rs) | `SlotEditor` 编辑单槽绑定、标题与外观，管理离页和保存状态 | 自动标题与用户命名分开，提交时保留布局基准 |
| [src/library_ui/slot_editor/picker.rs](crates/host/src/library_ui/slot_editor/picker.rs) | 筛选候选、处理键盘选择及图标继承预览 | `picker_pane` 供单槽编辑器使用，区分继承和本地覆盖 |

<a id="lib-files"></a>

### 11.3　共享库、工具、SDK 与示例（索引 181 个文件）

[共享代码的协作入口](#libs-1) · [协议与包契约](#libs-2) · [录屏工具](#libs-recording-tool) · [脚本编辑器](#libs-script-editor) · [翻译偏好](#libs-translation-preferences) · [目录签名工具](#libs-3) · [开发者命令行](#libs-4) · [检查器与构建接入](#libs-5) · [源码规则](#libs-6) · [编译器、运行时约束与签名](#libs-7) · [共享界面与资源](#libs-8) · [语义令牌与组件](#libs-9) · [图标选择与继承](#libs-10) · [滚动视口与 Windows 材质](#libs-11) · [SDK 随包入口和插件运行时](#libs-12) · [四个无窗口模板](#libs-13) · [随包插件开发指南](#libs-14) · [独立进程与窗口模板](#libs-15)

<a id="libs-1"></a>

#### 共享代码的协作入口（crates）

修改共享入口前，先看[共享组件的检查规则](docs/03_界面与交互规范/共享组件与交互规范.md#维护共享组件)。涉及受保护的共享库、检查器或 SDK 生成器时，按[审核流程](README.md#审核规则和签署产物)核对范围。

<a id="libs-2"></a>

#### 协议与包契约（crates/protocol）

Host、插件和 SDK 以同一套类型解释清单和 IPC。修改字段时要同时看序列化、能力协商、注册比对、旧包兼容与错误返回。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](crates/protocol/Cargo.toml) | 锁定 serde、semver、chrono 和 sha2 等依赖 | 仅 Windows 分支引入管道需要的系统接口，独立模板也携带此包 |
| [src/lib.rs](crates/protocol/src/lib.rs) | 定义 `Frame`、`Message`、`FEATURES`，提供 `read_frame` 和 `write_frame` | 会话校验同时看插件、运行实例与代次，收发双方须遵守帧大小限制 |
| [src/manifest.rs](crates/protocol/src/manifest.rs) | `Manifest::parse` 检查版本、依赖、权限和扩展，`ActionDefinition` 解析入口与并发 | 导入、升级和 SDK 共用，留意未声明入口的旧包与 `parse_embedded` 的用途 |
| [src/schema.rs](crates/protocol/src/schema.rs) | `Schema` 检查定义、默认值与实际输入，处理敏感字段与数值边界 | 设置和动作参数均依赖它，公开视图走 `public_value` |
| [src/json.rs](crates/protocol/src/json.rs) | `JsonNode` 在反序列化前拒绝重复键和超过 32 层的嵌套 | 由 `parse_json` 调用，直接读为 `Value` 会丢掉重名键证据 |
| [src/package.rs](crates/protocol/src/package.rs) | `PackageFile` 校验资源路径、大小与摘要，`validate_pe` 检查可执行文件 | 导入与 SDK 打包须一致限制入口路径、单文件及总量 |
| [src/pipe.rs](crates/protocol/src/pipe.rs) | Windows 命名管道的 `Server`、`connect_client` 和 `TimedIo` | Host 建服务端，插件连接，调整读写时保留进程身份核对和超时 |
| [src/app_chord.rs](crates/protocol/src/app_chord.rs) | `AppChord` 解析组合键，规范修饰键顺序、键名与虚拟键码 | 前台按键请求在两端使用同一表示，注意系统键识别 |
| [src/clipboard.rs](crates/protocol/src/clipboard.rs) | 剪贴板插件专用设置消息和统计 | `clipboard.settings.v1` 提供当前基础设置，v2 消息保留协议兼容 |
| [src/script_editor.rs](crates/protocol/src/script_editor.rs) | `Part` 分片，`Assembly` 按序拼接，`Outbox` 控制发送节奏 | Host 与脚本编辑器协同收发大文档，变动时核对 Unicode、上限和流控 |

<a id="libs-recording-tool"></a>

#### 录屏工具（crates/recording-tool）

Host 负责选择和确认录屏程序，截图插件在录屏前重新校验。框选、录制会话、录屏预览、离线识别均留在截图插件。快速预览复用程序校验和进程管理代码，使用自己的可选解码配置。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](crates/recording-tool/Cargo.toml) | 声明文件、摘要和 Windows 进程管理依赖 | 作为内部库独立构建，不依赖 Host、插件或 GPUI |
| [src/lib.rs](crates/recording-tool/src/lib.rs) | 导出 `Ffmpeg`、`FfmpegSettings`、`ToolError` 和 `process` | Host 比对已保存配置。截图插件仍通过 `Ffmpeg::load` 核验实际文件 |
| [src/ffmpeg.rs](crates/recording-tool/src/ffmpeg.rs) | 检测 FFmpeg 版本和摘要，读写 `recording-tool.json` | 录制到预览使用同一锁定的可执行文件 |
| [src/process.rs](crates/recording-tool/src/process.rs) | `Child` 管理工具进程、管道、作业对象、超时和停止 | 取消时等待进程及读取线程结束 |

<a id="libs-script-editor"></a>

#### 脚本编辑器（crates/script-editor）

[Host 设置页](crates/host/src/library_ui/script_settings.rs)和[插件独立窗口](plugins/script-actions/src/main.rs)共用编辑器和脚本模型。内嵌页通过 `scriptActions.editor.v1` 与[脚本动作插件](#plugins-3)交换文档。插件保存脚本并同步动作目录，Host 核对修订与执行授权。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](crates/script-editor/Cargo.toml) | 声明 GPUI Kit、共享 UI、协议及文件和环境探测依赖 | 作为工作区内部库接入 UI 构建检查 |
| [src/lib.rs](crates/script-editor/src/lib.rs) | 导出模型、环境探测和编辑组件 | Host 挂载内嵌页，插件可按需打开独立编辑窗口 |
| [src/model.rs](crates/script-editor/src/model.rs) | `Script`、`Profile` 定义来源、解释器、运行和传参方式 | [导入指纹](plugins/script-actions/src/store/imports.rs)使用脚本定义序列化后的字节，改动时核对字段顺序、默认值和省略规则 |
| [src/filenames.rs](crates/script-editor/src/filenames.rs) | `check_filename` 约束脚本文件名，按解释器建议后缀 | 文件选择器与导出器共用 |
| [src/interpreters.rs](crates/script-editor/src/interpreters.rs) | 定位本地解释器，探测可用环境 | 编辑器和运行前检查共用，探测不执行脚本 |
| [src/local_path.rs](crates/script-editor/src/local_path.rs) | 判断磁盘类型、可自动探测路径和本地程序 | 访问未确认的共享路径前需显式选择 |
| [src/diagnostics.rs](crates/script-editor/src/diagnostics.rs) | `record` 记录执行标识、步骤、系统码、退出码和耗时 | 缓存日志轮转时不带脚本路径、参数或输出 |
| [src/distributions.rs](crates/script-editor/src/distributions.rs) | 从注册表枚举 WSL 发行版 | 通过 `interpreters::wsl_distributions` 供编辑器和插件共用 |
| [src/ui.rs](crates/script-editor/src/ui.rs) | 定义 `Entry`、`Event`、`Action` 与独立窗口事件循环 | `Entry` 也用于脚本存储，窗口内部事件按 `serde(skip)` 排除在传输之外 |
| [src/ui/editor.rs](crates/script-editor/src/ui/editor.rs) | `Editor` 管理草稿、导航、保存、运行和文件选择 | 切换条目或离开页面前检查未保存修改 |
| [src/ui/embedded.rs](crates/script-editor/src/ui/embedded.rs) | `EmbeddedHooks` 接入 Host 录制、运行和布局回调 | 通过 `EmbeddedSignal` 告知保存结果，断开时处理草稿 |
| [src/ui/embedded/list.rs](crates/script-editor/src/ui/embedded/list.rs) | 按名称与待配置状态筛选动作，组织列表与工具栏 | 管理员标记靠近运行入口，按键动作只展示组合键，详情、运行和更多各自命中 |
| [src/ui/fields.rs](crates/script-editor/src/ui/fields.rs) | `Fields` 将控件值绑定到脚本与环境配置 | 编辑器读写草稿时共用转换逻辑 |
| [src/icon_history_draft.rs](crates/script-editor/src/icon_history_draft.rs) | `IconHistoryDraft` 记录收藏增删、重排和本次应用的内置图标 | 两种编辑器、插件和 Host 共用净修改和合并规则，撤销最近使用时保留手动收藏 |
| [src/ui/icons.rs](crates/script-editor/src/ui/icons.rs) | 加载程序图标，维护编辑器内的默认图标、覆盖和配色 | 按 Host 协商能力开放图标和样式 |
| [src/ui/import_types.rs](crates/script-editor/src/ui/import_types.rs) | 定义导入行、冲突处置、附件和默认决策 | 预览表单与导入计划共用 |
| [src/ui/presentation.rs](crates/script-editor/src/ui/presentation.rs) | 组合来源、路径、参数、运行模式、输出和底部操作 | 内嵌及独立入口复用表单、运行设置摘要和管理员运行提示 |
| [src/ui/presentation/settings.rs](crates/script-editor/src/ui/presentation/settings.rs) | 按来源组织主程序内嵌编辑区域 | 复用编辑器控件，按主窗宽度安排字段 |
| [src/ui/shortcut.rs](crates/script-editor/src/ui/shortcut.rs) | 录制、预览并校验发给目标应用的组合键 | 与动作的全局唤起键分开，失焦时停止录制 |
| [src/ui/source_health.rs](crates/script-editor/src/ui/source_health.rs) | `SourceHealth` 异步检查已保存的路径与解释器 | 按修订匹配问题，避免将旧结果套用到已改草稿 |
| [src/ui/transfer.rs](crates/script-editor/src/ui/transfer.rs) | 处理文件选择、传输状态、预览、导出和重试操作 | 把用户决定发送给会话中的传输任务 |
| [src/ui/transfer/export.rs](crates/script-editor/src/ui/transfer/export.rs) | `ExportPanel` 管理勾选、建议文件名和导出页 | 动作包按勾选项汇总附带文件和路径引用，普通脚本只导出正文 |
| [src/ui/transfer/preview.rs](crates/script-editor/src/ui/transfer/preview.rs) | `ImportPanel` 显示定义差异、代码和修复选项 | 宽窄布局均通过预览索引映射到原条目。差异与待配置筛选只影响浏览，汇总、批量选择和提交覆盖整个包 |

<a id="libs-translation-preferences"></a>

#### 翻译偏好（crates/translation-preferences）

Host 和翻译插件统一读写 `sources-public-v1.json`。只有文件不存在时才沿用旧文件中明确选择的 UApiPro 和平台 AI。三个新来源必须单独开启。0.5.24 起，Host 和插件通过独立的 `reading-v1.json` 共享阅读配色和专注阅读设置。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](crates/translation-preferences/Cargo.toml) | 定义 `public-release`，声明序列化与文件操作依赖 | Host 和翻译插件分别向本库转发公开特性 |
| [src/lib.rs](crates/translation-preferences/src/lib.rs) | `Source`、`Sources`、`ReadingPreferences` 及偏好文件校验和原子保存 | 旧来源文件仅用于读取兼容项，阅读设置独立于来源 |

<a id="libs-3"></a>

#### 目录签名工具（crates/catalog-signer）

发布维护者在本机签名。目录使用的 Ed25519 密钥与 UI 检查器的构建身份分开管理。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](crates/catalog-signer/Cargo.toml) | 声明独立二进制及 ring、Windows 加密接口依赖 | 密钥操作在发布机运行，工具不随插件分发 |
| [src/main.rs](crates/catalog-signer/src/main.rs) | `init` 生成密钥，`sign` 和 `verify` 处理标准输入的原始字节 | 经 `#[path]` 复用 Host 的 `private_data.rs`，私钥由 DPAPI 保护，Host 内置公钥 |

<a id="libs-4"></a>

#### 开发者命令行（crates/sdk）

`lesportal-sdk` 同时服务开发者和发行脚本。它从嵌入源文件生成工程，打包时输出插件目录，生成 ZIP 是后续步骤。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](crates/sdk/Cargo.toml) | 声明 CLI、协议、检查器与模拟进程所需依赖 | 检查器兼作构建依赖和运行时校验库 |
| [build.rs](crates/sdk/build.rs) | 先运行 `lesportal_ui_lint::build`，再执行 `generated::sdk` | 生成模板文件表，清单变化须复核实际生成工程 |
| [src/main.rs](crates/sdk/src/main.rs) | `run` 分派命令，`checked` 读清单，`package` 校验并写入 EXE 和资源 | 校验阶段串联协议、图标与证明，输出使用新目录 |
| [src/scaffold.rs](crates/sdk/src/scaffold.rs) | `create` 从 `FILES` 生成五类独立工程、输入样例并重写依赖路径 | 窗口模板带共享 UI 和摘要，其他模板带 SDK 运行时，末尾检查迁移后的包 |
| [src/ui_check.rs](crates/sdk/src/ui_check.rs) | `project` 识别仓库与模板，`nearby` 沿清单、EXE 和当前目录查找源码 | 打包时必须能定位工程，核验共享库和对应二进制证明 |
| [src/icons.rs](crates/sdk/src/icons.rs) | `list` 搜索离线图标，`check` 检查清单中的动作图标 | 依赖共享 `action-icons.json`，升级 Kit 后与运行时解析同步 |
| [src/simulate.rs](crates/sdk/src/simulate.rs) | `run` 拉起真实子进程，`validate_registration` 核对注册，收集动作结果 | 用于合成输入与中断验证，模拟的 Host 能力有边界，退出时由 `OwnedChild` 清理 |

<a id="libs-5"></a>

#### 检查器与构建接入（crates/ui-lint）

Cargo 的 `build` 路径、命令行和 SDK 共享检查库。提交检查从 Git 索引导出候选文件，受保护内容还要与独立签署的基线核对。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](crates/ui-lint/Cargo.toml) | 用 syn、proc-macro2 解析 Rust，用 toml 读取包关系 | 自举构建和常规检查都要算 SHA-256，改依赖同步审查锁文件 |
| [src/lib.rs](crates/ui-lint/src/lib.rs) | `check_package`、`check_workspace` 与 `build` 汇总规则、审批和证据 | 从 Host 构建脚本进入时检查整个工作区 |
| [src/main.rs](crates/ui-lint/src/main.rs) | 分派单包、工作区、暂存区、运行时和产物检查命令 | `staged` 用 `git checkout-index` 隔离未暂存改动，`reviewed` 调用独立验证器 |
| [build.rs](crates/ui-lint/build.rs) | 检查编译器接入，调用 `Trust.ps1`，生成规则快照和输入标识 | 检查器自身需先自举，不能循环依赖业务包的构建入口 |
| [build/check.rs](crates/ui-lint/build/check.rs) | 业务包共用的构建脚本，调用 `lesportal_ui_lint::build` | 由 Cargo 的 `package.build` 指向，迁移模板必须改相对路径 |
| [build/files.rs](crates/ui-lint/build/files.rs) | `policy` 枚举规则、驱动和辅助文件并统一换行 | 自举快照和现行规则比对共用，拒绝重解析点 |
| [build/output.rs](crates/ui-lint/build/output.rs) | `write`、`publish`、`verify` 管理预期文件、目录和内容 | 检查器与受控生成器共用，注意复用 `OUT_DIR` 时的多余文件 |
| [build/review.json](crates/ui-lint/build/review.json) | 列明共享 UI 和仓库发布入口等受保护路径 | 审批程序与独立验证脚本共同读取，增删受保护入口需同步审核 |
| [ui.policy](crates/ui-lint/ui.policy) | 存放签名策略序号、三组摘要、发布公钥和签名 | 独立审批产生，常规构建只校验和使用 |
| [src/approval.rs](crates/ui-lint/src/approval.rs) | `group` 按相对路径和统一换行后的内容计算摘要，`verify` 核对内置审批 | 主仓库与独立模板采用不同检查范围 |
| [src/artifact.rs](crates/ui-lint/src/artifact.rs) | `inputs` 从登记成员和本地依赖重建输入摘要 | SDK 包括嵌入模板，Host 包括全工作区，嵌套源码 `wheel/target` 计入 |
| [src/evidence.rs](crates/ui-lint/src/evidence.rs) | `record` 登记构建输入，`verify_artifact` 和 `verify_plugin` 核对签名证明 | 将签名、可执行文件身份与源码联系起来，区分发行和开发场景 |
| [src/foundation.rs](crates/ui-lint/src/foundation.rs) | `embedded` 生成窗口模板共享库基线，`verify_sdk` 对照 SDK 内置内容 | 窗口工程须保留 `.cargo/lesportal-ui.sha256` 与原共享库 |
| [src/generated.rs](crates/ui-lint/src/generated.rs) | `expected` 重建语言、主题、运行时、规则快照和 SDK 模板表 | `templates` 递归嵌入源文件，特意跳过进程示例的 `src/bin` |
| [src/packages.rs](crates/ui-lint/src/packages.rs) | `locate`、`members` 和 `inspect` 确定工作区、目标与构建接入 | 区分仓库、生成模板和独立单包，检查显式目标和本地依赖 |
| [src/dependency_policy.rs](crates/ui-lint/src/dependency_policy.rs) | 校验依赖声明、来源、锁文件及过程宏和 UI 依赖分类 | 核对直接与传递依赖，新增依赖需同步审核元数据 |
| [src/registry.json](crates/ui-lint/src/registry.json) | 保存已登记依赖的包名、版本、校验和及类别 | 与 `Cargo.lock` 用途不同，作为依赖策略的核查依据 |
| [src/sources.rs](crates/ui-lint/src/sources.rs) | `inventory`、`references` 和 `scan` 枚举源码、检查引用与生成入口 | 未被当前编译目标选中的 Rust 文件仍需检查 |

<a id="libs-6"></a>

#### 源码规则（crates/ui-lint/src）

语法树遍历器将表达式、变量来源、组件构造和跨文件引用分派给细分规则。共享层有专门的职责检查。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [rules.rs](crates/ui-lint/src/rules.rs) | `Checker` 遍历语法树，`Imports` 解析引用，`verify_engine` 比对检查器版本 | 按文件、函数和表达式发出诊断，与编译器语义检查互补 |
| [rules/drawing.rs](crates/ui-lint/src/rules/drawing.rs) | 检查绘制引用、方法、实现块和外部函数声明 | 复用驱动绘制策略，增加原生绘制时要同时核对调用位置 |
| [rules/dynamic.rs](crates/ui-lint/src/rules/dynamic.rs) | 检查令牌相关结构体、派生实现、类型转换和泛型调用 | 控制配置或外部值成为设计令牌的路径 |
| [rules/main_window.rs](crates/ui-lint/src/rules/main_window.rs) | 检查普通和开发主窗的创建顺序、根插件注册和字号设置 | UI012 在源码阶段检查同步调用 |
| [rules/macros.rs](crates/ui-lint/src/rules/macros.rs) | `macro_tokens` 分析宏中的令牌与可解析表达式 | 与宏展开后的编译检查配合，保留源码定位信息 |
| [rules/origins.rs](crates/ui-lint/src/rules/origins.rs) | `Definitions` 追踪声明、固定值、别名和写入 | 局部遮蔽、可变借用或条件分支会改变来源判定 |
| [rules/shared.rs](crates/ui-lint/src/rules/shared.rs) | 约束共享层中的控件入口、重命名、类型及样式调用 | 维护 UI011、UI012 时同时核对驱动入口表和组件实现 |
| [rules/shared/metrics.rs](crates/ui-lint/src/rules/shared/metrics.rs) | `Catalog` 收集令牌，`check_metric` 核对参数、常量及测量来源 | 区分设计尺寸、内容像素、用户色与动态缩放 |
| [rules/values.rs](crates/ui-lint/src/rules/values.rs) | 识别间距比例、常量、令牌表达式和字面量颜色 | 为调用点提供值分类，变更时核对表达式尾值和嵌套块 |

<a id="libs-7"></a>

#### 编译器、运行时约束与签名（crates/ui-lint/driver）

`Prepare.ps1` 准备专用编译器和包装器。编译阶段用解析后的定义与类型复查，产物验证阶段同时检查 PE 内的标识与外部签名。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Prepare.ps1](crates/ui-lint/driver/Prepare.ps1) | 验证审批和锁定工具链，编译编译器与包装器并签署工具清单 | 在 x64 MSVC 环境执行，审批策略或受保护工具变化后需重新准备 |
| [Trust.ps1](crates/ui-lint/driver/Trust.ps1) | 核对策略签名、保护范围、工具身份和审批序号 | 提交钩子使用安装到 Git 元数据目录的可信副本 |
| [reviewer.pub](crates/ui-lint/driver/reviewer.pub) | 保存审批签名的验证公钥 | 验证脚本和 Rust 信任模块使用，与目录签名公钥用途不同 |
| [launcher.rs](crates/ui-lint/driver/launcher.rs) | 包装 rustc 调用，校验安装和生成目录，关联链接标识与签名回执 | 由 Cargo 包装器配置接入，工具、输入和编译参数需匹配。仅链接主程序时用 Windows SDK 的 `rc.exe` 编译 [lesportal.ico](crates/host/resources/lesportal.ico) |
| [compiler.rs](crates/ui-lint/driver/compiler.rs) | 通过 `Audit::after_analysis` 在代码生成前启动语义审计 | 使用 rustc 私有接口，与锁定编译器配套 |
| [semantic.rs](crates/ui-lint/driver/semantic.rs) | `audit` 检查实际解析到的定义、所属类型、值来源与调用点 | 能看见宏展开和别名，范围受当前目标与条件编译限制 |
| [layout.rs](crates/ui-lint/driver/layout.rs) · [placement.rs](crates/ui-lint/driver/placement.rs) | UI012 核对根字号、图标尺寸、窗口重排与显示器选取 | 按编译后的类型和调用来源判断，动态效果仍需实机核对 |
| [ownership.rs](crates/ui-lint/driver/ownership.rs) | 列出控件、样式及测量方法的构造和调用归属 | 语法树与编译器共享入口表，移动组件须同步检查 |
| [drawing.rs](crates/ui-lint/driver/drawing.rs) | `Site` 和 `forbidden` 等按包、位置与类型约束绘制、位图及原生 API | 新增画布、资源加载或系统绘制入口时核对两层规则 |
| [roles.rs](crates/ui-lint/driver/roles.rs) | `Role` 核对受管参数类型，追踪动态值、缩放和颜色来源 | 与共享令牌定义联动，避免丢失语义类型 |
| [runtime.rs](crates/ui-lint/driver/runtime.rs) | `validate` 检查共享尺寸与交互关系，`split_layout` 判断分区布局 | 同一源码供检查器和运行时使用，后者由受控生成器引入 |
| [trust.rs](crates/ui-lint/driver/trust.rs) | 通过 Windows CNG 校验策略和驱动，`Builder` 签署构建记录 | 读取审批公钥并区分构建身份，验证端须沿用同一载荷格式 |
| [stamp.rs](crates/ui-lint/driver/stamp.rs) | `LESPORTAL_UI_BUILD` 把包名、二进制目标和输入摘要写入 `.lpui` 节 | 由包装器链接进入 EXE，内部记录和外部证明各有版本 |
| [identity.rs](crates/ui-lint/driver/identity.rs) | `matches` 直接读取 PE 布局并核对内嵌身份 | 供包装器和产物验证调用，核验过程无需运行待查程序 |

<a id="libs-8"></a>

#### 共享界面与资源（crates/ui）

Host 与独立窗口在各自进程使用 `lesportal-ui`。先从窗口类型决定入口，再通过 `design` 选择组件和语义令牌。资源会进入构建快照与窗口模板。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](crates/ui/Cargo.toml) | 引入 GPUI Kit、序列化与 Windows 图像、合成和窗口 API | 构建依赖检查器，共享库依赖变化会影响窗口插件与 SDK |
| [build.rs](crates/ui/build.rs) | 执行 `lesportal_ui_lint::build` 和 `generated::ui` | 语言宏、主题数值与运行时契约在构建阶段生成 |
| [resources/lesportal-pane-theme.json](crates/ui/resources/lesportal-pane-theme.json) | Kit 双主题、字体、圆角与语义色来源 | 浅暗两套主题的共用字段须一致，变动时核对原生底色与离线原型 |
| [resources/zh-CN.json](crates/ui/resources/zh-CN.json) | 共享中文文案，包括图标选择、通用控件等 | 和 Host 资源合并生成 `zh!`，两份文件之间不能重名 |
| [resources/host-zh-CN.json](crates/ui/resources/host-zh-CN.json) | 平台、存储、更新和其他 Host 页面文字 | 修改键名须同步调用方，生成器检测重复键 |
| [resources/action-icons.json](crates/ui/resources/action-icons.json) | 动作图标的稳定 ID、中文名、分类及检索词 | Kit 提供实际图形，SDK 与运行时共享这份索引 |
| [src/lib.rs](crates/ui/src/lib.rs) | 导出共享接口，`Appearance` 读写与应用外观，`watch_appearance` 跟踪修改 | 窗口根据主题、系统透明效果与材质支持决定最终底色 |
| [src/titlebar.rs](crates/ui/src/titlebar.rs) | `WindowFrame` 统一窗框、标题栏与拖动，`open_window`、`open_window_with_caption` 和 `open_floating_window` 返回开窗任务 | 在更新回调外等待任务。区分普通窗口与浮层，标题按钮反馈内缩时保留系统命中区域 |
| [src/compact.rs](crates/ui/src/compact.rs) | `main_window_button`、`compact_button` 管理焦点与紧凑按钮尺寸 | 主窗及内嵌页走主窗入口，紧凑按钮区分可见高度和点击高度 |
| [src/foreground.rs](crates/ui/src/foreground.rs) | `request_window_foreground` 检查归属、可见性和预期前台再请求激活 | 必须在所属窗口线程执行，最终前台由 Host 另行核实 |
| [src/transient_hint.rs](crates/ui/src/transient_hint.rs) | `TransientHint` 在指定屏幕点所属显示器显示短提示 | `show_attention` 返回初始错误并在正常收起或入场失败时回报，截图撤下前检查 `attention_presented` |
| [src/surface.rs](crates/ui/src/surface.rs) | `ReadingSurface` 按分组、列表、面板和文字解析阅读底色 | 按当前窗口材质调整透明度，缺少背景层时回到实色 |
| [src/input.rs](crates/ui/src/input.rs) | `Input` 在 Kit 编辑器外统一单行框、前缀、粘贴及禁用表现 | 编辑器持有文本和焦点，查询和紧凑输入选择对应外框 |
| [src/input/frame.rs](crates/ui/src/input/frame.rs) | `Frame` 与 `Scanline` 计算圆角边框的像素覆盖并合并绘制区段 | 与窗口像素舍入一致，多行编辑器中段无需逐行采样 |
| [src/application_icon.rs](crates/ui/src/application_icon.rs) | `ApplicationIcon` 封装 Windows Shell 图标，`load_pixels` 取像素 | 读取图标可能访问磁盘，调用方在工作线程加载并复用 |
| [src/layered_bitmap.rs](crates/ui/src/layered_bitmap.rs) | `LayeredBitmap` 管理原生 BGRA 位图、内存设备上下文与上传 | 使用物理像素，位图和绘图资源由创建线程持有并释放 |

<a id="libs-9"></a>

#### 语义令牌与组件（crates/ui/src）

页面负责内容、状态、行为和尺寸约束。下列模块统一处理状态反馈、布局和绘制，专用绘制入口仅用于相应内容。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [design.rs](crates/ui/src/design.rs) | 汇总公开接口，构造 `inset_list`、`list_row`、`check_surface` 和 `window_button` | 列表边距放在父容器，独立工具按钮与主窗按钮分开选择 |
| [design/tokens.rs](crates/ui/src/design/tokens.rs) | 定义 `SizeToken`、`SpacingToken`、`ColorToken` 等类型及用途常量 | 吸收生成的主题值，受管接口传语义类型，测量或绘制边界再取像素 |
| [design/control_tokens.rs](crates/ui/src/design/control_tokens.rs) | 设置查询框最小高度、键帽基宽与序号占位 | `order_badge_width` 按最大序号预留空间，避免选中时挤动文字 |
| [design/icon_tokens.rs](crates/ui/src/design/icon_tokens.rs) | 规定图标框、网格列数、取色面板尺寸及预设色 | 列表、详情、轮盘和图标编辑器共用，核对不同密度的测量 |
| [design/window_tokens.rs](crates/ui/src/design/window_tokens.rs) | 归集标题区、短提示、材质参数和 `ScrollbarTokens` | 窗口底色与局部阅读层共同决定透明度，滚动条粗细和命中宽度分开 |
| [design/media_tokens.rs](crates/ui/src/design/media_tokens.rs) | 管理画布、录制、倒计时、轮盘文字与标注调色板 | 标注数据可能依赖既有色值与顺序，不能随主题任意变换 |
| [design/controls.rs](crates/ui/src/design/controls.rs) | 组合输入、滑块、图标按钮、键帽、开关行、反馈行、慢操作延迟与代码块 | 业务传入 ID、状态与事件，控件集中确定外观和尺寸 |
| [design/widgets.rs](crates/ui/src/design/widgets.rs) | 统一构造复选框、单选组、开关、页签、菜单项、进度与空态 | 局部勾选用 `checkbox`，整行勾选由 `check_surface` 管理 |
| [design/layout.rs](crates/ui/src/design/layout.rs) | `group_card`、`list_surface`、`actions` 等组合分组和表单布局 | 读取实际承载窗口的材质，带框列表留白只设置一层 |
| [design/navigation.rs](crates/ui/src/design/navigation.rs) | `NavigationItem`、`navigation_group` 与分段选择组件 | 固定和滚动入口共用对齐规则，业务路由和事件留在调用方 |
| [design/row.rs](crates/ui/src/design/row.rs) | `ListRow` 封装 Kit 列表项，`CheckSurface` 提供整行勾选布局 | 同一目标处理焦点、禁用与反馈，可用 `track_focus` 恢复原行焦点，独立操作使用同级目标 |
| [design/panel.rs](crates/ui/src/design/panel.rs) | 命令面板查询区、分隔线、菜单和 `RowFace` 行状态 | 动画移动中各行只绘制自己的选中区域，测量与渲染共用留白 |
| [design/typography.rs](crates/ui/src/design/typography.rs) | 定义正文、标题、说明等文字角色及 `window_text_width` 等测量 | 字号和行高成对变化，主窗文字设置保持在本窗口 |
| [design/motion.rs](crates/ui/src/design/motion.rs) | `PanelEntrance`、`PreviewMotion`、`DialogReveal` 和 `HintMotion` 共用 Kit 动效设置 | 上方短提示按目标屏幕刷新间隔更新中心缩放和透明度，遵守系统减少动效设置 |
| [design/dialog_composition.rs](crates/ui/src/design/dialog_composition.rs) | `DialogComposition` 在 Fast 默认覆盖层的父层上缩放 Kit 弹窗，遮罩始终画在窗口底层 | 入场、静止和退场共用同一绘制表面，停稳时恢复交互，退场结束或弹窗销毁时移除父层 |
| [design/runtime.rs](crates/ui/src/design/runtime.rs) | `split_list` 和 `split_list_segment` 核对实际边界，检查缩放、字体、主题和交互约束 | `SplitContent` 配齐详情区和操作区，诊断回调仅接收固定码 |
| [design/runtime/contract.rs](crates/ui/src/design/runtime/contract.rs) | 引入 `OUT_DIR/runtime.rs` 的共享运行时规则 | 源头是检查器 `driver/runtime.rs`，更改约束需核对构建端与运行端 |
| [design/media.rs](crates/ui/src/design/media.rs) | 封装选区遮罩、拖柄、录制指示、工具栏和标注输入 | 覆盖层保持画布透明，周围操作控件随主题调整 |
| [design/drawing.rs](crates/ui/src/design/drawing.rs) | 以 `visible_icon`、`capture_image`、`radial` 等适配 GPUI 绘制与定位 | 上层传数据或几何量，按可见性延迟加载，绘制上下文留在组件内部 |
| [design/native.rs](crates/ui/src/design/native.rs) | `wheel_caption_mask`、`countdown_surface` 和 `paint_capture_edge` 处理原生绘制 | Windows 文字覆盖与录制边线专用，遵守窗口线程和绘制消息约束 |

<a id="libs-10"></a>

#### 图标选择与继承（crates/ui/src）

动作外观的存储值与当前主题绘制出的颜色分开。Host 与插件各自管理本层偏好，列表与轮盘共用解析结果。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [icons.rs](crates/ui/src/icons.rs) | `IconCatalog` 读目录，`IconChoice` 表示图形，`IconHistory` 管理最近使用，`IconView` 渲染 | 跨进程自有图片使用有界 PNG 数据，脚本条目另有快照和更新类型 |
| [icons/bitmap.rs](crates/ui/src/icons/bitmap.rs) | 提取程序图标、校验 PNG、缩放并编码缩略图 | 导入图片先控大小并检查完整封装，避免把本机路径当作可移植资源 |
| [icons/picker.rs](crates/ui/src/icons/picker.rs) | `IconPicker` 组织查询、分类、收藏、导入与滚动网格 | 调用方提供受限高度，分别处理应用与历史事件。嵌入弹窗时核对 [Esc、草稿和保存状态](sdk/skills/lesportal-plugin-dev/references/ui.md#选图草稿与关闭) |
| [icons/picker/colors.rs](crates/ui/src/icons/picker/colors.rs) | `new_styled` 开启外观编辑，`ColorPanel` 协调预设、十六进制与 HSL | 同一时刻仅编辑一项颜色，提交前核对无效输入与重置 |
| [icons/style.rs](crates/ui/src/icons/style.rs) | `IconStyle` 合并覆盖，`IconAppearance` 解析主题和表面适用的前背景色 | 保存各层覆盖，勿把某一次渲染解析后的颜色写回偏好 |

<a id="libs-11"></a>

#### 滚动视口与 Windows 材质（crates/ui/src）

滚动逻辑由视口和输入路由共同处理。原生材质模块管理 GPUI 内容窗口背后的独立合成资源，轮盘有自己的背景生命周期。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [scroll/container.rs](crates/ui/src/scroll/container.rs) | `ScrollContainer` 提供纵横视口、`uniform_list`、`tracked_vertical`、`two_axis` 与 `tracked` | 使用稳定 ID 并约束滚动方向尺寸。单轴滚动条统一留边，双轴轨道位于画布实测范围外 |
| [scroll.rs](crates/ui/src/scroll.rs) | `WheelState` 在窗口内路由滚轮事务，安排、推进或取消运动 | 嵌套视口到边界后可让同轴父级接手 |
| [scroll/curve.rs](crates/ui/src/scroll/curve.rs) | `WheelCurve` 采样位移与速度并重设目标 | 连续滚轮输入重定向时关注速度衔接及短距离收敛 |
| [scroll/input_region.rs](crates/ui/src/scroll/input_region.rs) | `InputRegion` 跟随已布局视口建立输入范围 | 保留子元素的尺寸、滚动原点与虚拟列表测量 |
| [scroll/wheel_input.rs](crates/ui/src/scroll/wheel_input.rs) | 读取 Windows 原始滚轮增量，计算行距、翻页和精确距离 | 只在当前消息分派期间保留原始增量，处理嵌套消息 |
| [material.rs](crates/ui/src/material.rs) | `BackdropHost` 与 `Binding` 管理原生层绑定、位置同步和材质切换 | 根据系统能力和窗口状态处理实色、磨砂与高斯效果，关闭时释放资源 |
| [material/accent.rs](crates/ui/src/material/accent.rs) | 封装 User32 窗口强调策略、系统模糊和清除操作 | 动态获取系统接口，失败时不能假定总有有效的系统错误码 |
| [material/frame.rs](crates/ui/src/material/frame.rs) | 扩展客户区，协调标题拖动、圆角区域与 `resize_edge` | `CapturePopupMask` 复用区域管理，在系统无法遮蔽新截图窗口时临时清空可见区域 |
| [material/corners.rs](crates/ui/src/material/corners.rs) | `Corners` 管理四角辅助窗，按覆盖率绘制边缘 | 随主窗显示、移动和隐藏，处理辅助窗口提前销毁 |
| [material/effect.rs](crates/ui/src/material/effect.rs) | `BackdropEffect` 描述合成效果，`backdrop_factory` 构建效果工厂 | Direct2D 属性顺序和类型须匹配 Windows 合成接口 |
| [material/scene.rs](crates/ui/src/material/scene.rs) | `Scene` 管理高斯背景、边线、深浅切换和模糊参数提交 | 区分待提交与已确认的值，几何变化时更新合成场景 |
| [material/wheel.rs](crates/ui/src/material/wheel.rs) | `WheelBackdrop` 管理轮盘圆形背景，`position_pair` 同批显示或隐藏前景和背景 | 轮盘合成器由渲染线程持有，跨显示重置复用，调度队列关闭后释放 |

<a id="libs-12"></a>

#### SDK 随包入口和插件运行时（sdk）

开发者从 `README.md` 进入，命令行实现位于 `crates/sdk`。无窗口模板通过 `Plugin` 实现业务，`serve` 负责与 Host 协作。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [README.md](sdk/README.md) | 介绍开发包组成、五个模板、命令、接入和验收 | 保留独立解压后仍然可用的相对路径和命令 |
| [runtime/Cargo.toml](sdk/runtime/Cargo.toml) | 声明 `lesportal-sdk-runtime`，依赖协议和 JSON 库 | 四种无窗口模板共用，构建脚本仍接入 UI 检查 |
| [runtime/src/lib.rs](sdk/runtime/src/lib.rs) | `Plugin`、`ActionContext` 和 `serve` 连接业务回调、设置、前台操作、能力查询与后台时钟 | `Wire` 收发会话帧，新增回调需与协议及 Host 的能力协商配套 |
| [runtime/src/ai.rs](sdk/runtime/src/ai.rs) | `AiChat` 封装完整与流式响应，`AiCancellation` 管理取消 | 通过 `ActionContext` 请求 Host 代发，保留错误与执行 ID 关联 |

<a id="libs-13"></a>

#### 四个无窗口模板（sdk/examples）

`new` 将选中模板的源码、包配置和清单迁入独立工程的 `plugin/`。清单通过 `include_bytes!` 嵌入程序，变更后需要重新编译。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [minimal/Cargo.toml](sdk/examples/minimal/Cargo.toml) | 定义最小可执行包 `lesportal-sdk-minimal` | 只用运行时和 JSON 完成业务，保留通用检查入口 |
| [minimal/package/manifest.json](sdk/examples/minimal/package/manifest.json) | 只声明 `echo` 及其输入输出，使用合成文本 | 适合作为不申请额外权限的起点 |
| [minimal/src/main.rs](sdk/examples/minimal/src/main.rs) | `Echo::invoke` 返回文字，空 OCR 输入返回 `OCR_UNAVAILABLE` | 由 `serve` 注册，保留未知动作错误分支 |
| [action/Cargo.toml](sdk/examples/action/Cargo.toml) | 定义 `lesportal-sdk-action` 和本地运行时依赖 | 模板移动目录时依赖和构建脚本路径一起调整 |
| [action/package/manifest.json](sdk/examples/action/package/manifest.json) | 声明回显、设置摘要、确认回执及提供者查询等动作 | `require-timer` 与 `sdk.timer` 依赖联动，其余动作可独立使用 |
| [action/src/main.rs](sdk/examples/action/src/main.rs) | `Echo::invoke` 读取设置、判断密钥是否存在、查询提供者 | 敏感值只返回是否配置，高风险调用决策交给 Host |
| [background/Cargo.toml](sdk/examples/background/Cargo.toml) | 定义独立的 `lesportal-sdk-background` 目标 | 与动作示例分别编译、安装，能力通过 Host 发现 |
| [background/package/manifest.json](sdk/examples/background/package/manifest.json) | 声明后台运行与 `status` 提供的 `sdk.timer` 能力 | 区分插件是否启用和计时服务是否运行 |
| [background/src/main.rs](sdk/examples/background/src/main.rs) | `Timer::set_background` 累积启停间隔，`invoke` 返回秒数和状态 | 以进程内的 `Instant` 和 `Duration` 计时，重启不延续累计值 |
| [ai/Cargo.toml](sdk/examples/ai/Cargo.toml) | 定义 `lesportal-sdk-ai` 目标，复用 SDK 运行时 | 模型连接交由 Host，无需引入上游服务客户端 |
| [ai/package/manifest.json](sdk/examples/ai/package/manifest.json) | 声明 `complete`、`stream`、`schedule-once` 和 `status` | 调整后台任务时同步核对所需能力和授权 |
| [ai/src/main.rs](sdk/examples/ai/src/main.rs) | `request` 发送固定文本，`background_tick` 消费一次性排队任务 | 使用真实 Host 可能产生模型费用，关闭后台会取消待处理任务 |

<a id="libs-14"></a>

#### 随包插件开发指南（sdk/skills/lesportal-plugin-dev）

同一套材料给开发者和 AI 查阅。新功能按设计、实现、打包和验收拆到相应参考，独立 SDK 应能直接阅读。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [SKILL.md](sdk/skills/lesportal-plugin-dev/SKILL.md) | 按需求分发模板与参考资料，串联实施和交付步骤 | 作为技能入口维护相对链接，避免依赖主仓库路径 |
| [agents/openai.yaml](sdk/skills/lesportal-plugin-dev/agents/openai.yaml) | 登记技能显示名、简介和默认示例请求 | 供支持此格式的工具发现，独立于 Rust 编译 |
| [references/quickstart.md](sdk/skills/lesportal-plugin-dev/references/quickstart.md) | 说明环境准备、工程创建、检查器和首次编译打包 | 版本升级同步维护旧模板迁移方法 |
| [references/manifest.md](sdk/skills/lesportal-plugin-dev/references/manifest.md) | 说明插件身份、兼容区间、元数据与依赖范围 | 随 `Manifest` 校验规则和字段演进更新 |
| [references/actions.md](sdk/skills/lesportal-plugin-dev/references/actions.md) | 指导配置触发入口、动作图标、面板正文、参数与结果 | 配合动作清单、图标目录和执行策略阅读 |
| [references/capabilities.md](sdk/skills/lesportal-plugin-dev/references/capabilities.md) | 说明提供者、AI、前台操作、回贴和桌面交互 | 区分模拟支持范围与真实 Host 授权行为 |
| [references/lifecycle.md](sdk/skills/lesportal-plugin-dev/references/lifecycle.md) | 比较会话实现，说明后台启停、数据目录与升级迁移 | 涉及跨版本数据时对照清单中的数据模式版本 |
| [references/security.md](sdk/skills/lesportal-plugin-dev/references/security.md) | 说明权限、密钥处理和本地诊断脱敏 | 设计设置、错误回执或日志前核对敏感字段边界 |
| [references/ui.md](sdk/skills/lesportal-plugin-dev/references/ui.md) | 提供窗口模板、共享组件、主题、焦点与界面检查指南 | 随共享 API 和基线升级，并核对独立工程能否照文档接入 |
| [references/packaging.md](sdk/skills/lesportal-plugin-dev/references/packaging.md) | 覆盖离线依赖、插件目录、构建证明、模拟与 ZIP 验收 | 同步 CLI 和打包器要求，区分真实进程模拟与 Host 实机验收 |

<a id="libs-15"></a>

#### 独立进程与窗口模板（examples）

`process-plugin` 同时提供 `window` 模板、升级样例和跨插件运行时样例。Cargo 自动发现 `src/bin` 中的独立入口，生成的窗口模板只带主入口和共享源码。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [process-plugin/Cargo.toml](examples/process-plugin/Cargo.toml) | 设置默认目标 `lesportal-example`，依赖协议、GPUI Kit、共享 UI 与异步通道 | 多个入口共用构建检查。生成独立工程后核对 `plugin/` 中的依赖和构建脚本路径 |
| [process-plugin/package/manifest.json](examples/process-plugin/package/manifest.json) | 声明基础样例的回显、打开窗口、选区及文件动作 | 由主入口嵌入，也是窗口模板的原始清单 |
| [process-plugin/src/main.rs](examples/process-plugin/src/main.rs) | 把基础清单交给 `app::run`，接入会话和窗口模块 | 独立工程从此入口替换示例业务 |
| [process-plugin/src/app.rs](examples/process-plugin/src/app.rs) | `run` 根据命名管道环境进入会话，否则等待标准输入结束 | 多种二进制共用进程入口，保留早期进程生命周期验证 |
| [process-plugin/src/session.rs](examples/process-plugin/src/session.rs) | `Session` 处理握手、升级试运行、动作和窗口交接 | 有 `runtime` 声明时转给 `runtime_loop`，普通调用保留防重和超时 |
| [process-plugin/src/window.rs](examples/process-plugin/src/window.rs) | `serve` 按顺序等待 `open`，`PendingWindow` 和 `PreparedWindow` 交接焦点，`ExampleWindow` 演示图标编辑 | [异步开窗](sdk/skills/lesportal-plugin-dev/references/ui.md#异步开窗)前后核对请求时限和取消状态，区分首帧与前台交接回执 |
| [process-plugin/package-upgrade/manifest.json](examples/process-plugin/package-upgrade/manifest.json) | 同 ID 的 0.2.0 升级清单，声明数据模式从 0 到 1 | 与旧包配对检验升级和迁移，保持入口文件名兼容 |
| [process-plugin/src/bin/lesportal-example-upgrade.rs](examples/process-plugin/src/bin/lesportal-example-upgrade.rs) | 选择升级清单并复用 `app::run` | 打包脚本把独立构建目标配给升级包，区别于基础目标 |
| [process-plugin/src/runtime_loop.rs](examples/process-plugin/src/runtime_loop.rs) | `Work` 管理在途任务、取消、心跳、后台计时和跨插件调用 | 三个示例按 ID 区分 A → B → C，包含故障与诊断分支 |
| [process-plugin/package-runtime-a/manifest.json](examples/process-plugin/package-runtime-a/manifest.json) | 声明调用链入口、后台、窗口、检查点和异常动作 | 为并发、取消、挂起及崩溃验收提供不同动作 |
| [process-plugin/src/bin/lesportal-runtime-a.rs](examples/process-plugin/src/bin/lesportal-runtime-a.rs) | 嵌入 A 清单，以独立进程进入共享会话 | `relay` 从此端发往 B，变更 ID 时核对路由 |
| [process-plugin/package-runtime-b/manifest.json](examples/process-plugin/package-runtime-b/manifest.json) | 只暴露中转动作 `relay` | 用于验证链路中间节点的依赖和结果传递 |
| [process-plugin/src/bin/lesportal-runtime-b.rs](examples/process-plugin/src/bin/lesportal-runtime-b.rs) | 嵌入 B 清单，复用进程和窗口模块 | 中转逻辑在共享循环，向 C 发起子调用 |
| [process-plugin/package-runtime-c/manifest.json](examples/process-plugin/package-runtime-c/manifest.json) | 声明调用终点及后台状态查询 | 可独立验证终点失败与计时行为 |
| [process-plugin/src/bin/lesportal-runtime-c.rs](examples/process-plugin/src/bin/lesportal-runtime-c.rs) | 嵌入 C 清单，以独立实例运行终点逻辑 | 按 `fail` 参数返回完成或 `LEAF_FAILED`，经中间节点回传 |

<a id="plugin-files"></a>

### 11.4　官方插件（plugins）

[剪贴板历史](#plugins-1) · [截图](#plugins-2) · [脚本动作](#plugins-3) · [智能搜索](#plugins-4) · [翻译](#plugins-5) · [音量混音器](#plugins-6) · [窗口置顶](#plugins-7) · [快速预览](#plugins-8) · [文件解锁器](#plugins-9)

新增官方插件时，按[插件维护规范](docs/04_插件开发规范/插件开发与分发.md#维护者发布与来源核对)登记工作区，并核对[构建检查](docs/03_界面与交互规范/共享组件与交互规范.md#强制检查)。

<a id="plugins-1"></a>

#### 剪贴板历史（plugins/clipboard）

`clipboard.panel` 打开历史窗口。后台记录由 Host 的授权和插件的暂停状态共同决定，关闭浮窗后仍可记录。回贴时插件写入系统剪贴板，Host 负责核对目标并发送粘贴按键。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](plugins/clipboard/Cargo.toml) | 声明 SQLite、图像解码和 Win32 剪贴板依赖 | 分页沿用历史库的复制时间索引和行 ID |
| [README.md](plugins/clipboard/README.md) | 解释记录范围、回贴规则和清理选项 | 排查历史迁移时注意仅保存文件路径 |
| [package/manifest.json](plugins/clipboard/package/manifest.json) | 声明 `clipboard.panel` 和 `clipboard.paste` 权限 | Host 据此登记动作及前台交接能力 |
| [src/main.rs](plugins/clipboard/src/main.rs) | 主线程启动 GPUI，工作线程运行会话 | 会话退出时发送 `Quit`，异常写入诊断 |
| [src/session.rs](plugins/clipboard/src/session.rs) | `Session` 完成握手、授权变更、动作取消和窗口激活 | 撤销授权不等待历史查询或窗口关闭 |
| [src/bridge.rs](plugins/clipboard/src/bridge.rs) | 定义双向消息 `UiAction`、`UiEvent` 和文件选择策略 | 以执行 ID 区分窗口，以序号区分查询 |
| [src/controller.rs](plugins/clipboard/src/controller.rs) | `Services` 控制监听，`Controller` 调度查询、写入与回贴 | `PasteState` 区分只复制、等待回贴和已请求 |
| [src/preferences.rs](plugins/clipboard/src/preferences.rs) | 根据 `LESPORTAL_PLUGIN_HISTORY_DIR` 读写 `preferences.json` | 读写暂停与回贴偏好，保留已保存的采集限制，损坏时保留原件 |
| [src/data.rs](plugins/clipboard/src/data.rs) | `History` 管理 `history.sqlite3`、去重、置顶、缩略图和清理 | 处理清空中断与迟到的采集数据，独立于 Host 目录库 |
| [src/data/search.rs](plugins/clipboard/src/data/search.rs) · [terms.rs](plugins/clipboard/src/data/terms.rs) | 分段读取、固定及类型筛选，正文、来源和路径按连续原文匹配 | 复制时间与 ID 双向定位，跨版本不拼接 |
| [src/data/images.rs](plugins/clipboard/src/data/images.rs) | 估算采集队列、解码和回写所需的图片内存，处理 PNG 与 DIB | 保留显式透明掩码，旧记录分别判断预览与双格式回写 |
| [src/data/tests.rs](plugins/clipboard/src/data/tests.rs) | 验证合并顺序、重复记录、置顶及全量清理恢复 | 涉及历史库事务或记录代际时复核 |
| [src/native.rs](plugins/clipboard/src/native.rs) | `Clipboard` 在线程中通过消息窗口监听并写回剪贴板 | 采集受队列容量与记录开关限制 |
| [src/native/selection.rs](plugins/clipboard/src/native/selection.rs) | 过滤模拟复制及恢复产生的通知 | 核对进程与序号，限时等待，不改变用户的录制开关 |
| [src/native/formats.rs](plugins/clipboard/src/native/formats.rs) | `Capture`、`Prepared` 读取与准备文本、富格式、图片和文件 | 处理 Win32 内存所有权及各格式大小上限 |
| [src/native/formats/office.rs](plugins/clipboard/src/native/formats/office.rs) | 按来源和格式声明识别表格，判断普通文字与图片的发布次序 | 表格取 Unicode 文字，不请求私有数据和预览 |
| [src/native/paths.rs](plugins/clipboard/src/native/paths.rs) | `check_files` 用有限工作线程检查文件可用性 | 仅在需要使用文件时探测，超时与缺失分别处理 |
| [src/ui.rs](plugins/clipboard/src/ui.rs) | `HistoryWindow` 协调检索、多选、预览、键盘和激活 | 按查询序号接收列表和缩略图，切换搜索条件时仅供绘制的旧结果与可操作行分开，关闭时释放图像 |
| [src/ui/paging.rs](plugins/clipboard/src/ui/paging.rs) | 近边界续读、方向键首尾循环及刷新定位 | 条目 ID 决定选择，未载入不代表筛选外 |
| [src/ui/history_row.rs](plugins/clipboard/src/ui/history_row.rs) | 按累计行高定位可见区，渲染图文记录并处理单击、右键和悬停 | 滚动不改变选择，单选时当前项未完整显示，首次回车只定位 |
| [src/ui/hover.rs](plugins/clipboard/src/ui/hover.rs) | 停留 160 毫秒后按需读取详情，优先在右侧展示可滚动的只读预览 | 按记录 ID 和行位置核对目标，取消过期请求，新内容就绪后连同来源行一起切换。悬停不改变键盘选择 |
| [src/ui/hover/card.rs](plugins/clipboard/src/ui/hover/card.rs) · [route.rs](plugins/clipboard/src/ui/hover/route.rs) | 预览定位、滚动、交叉淡化和指针路径判断 | 同一浮窗承接新内容，间隙可停留，斜向经过相邻记录时暂缓切换 |
| [src/ui/row_images.rs](plugins/clipboard/src/ui/row_images.rs) | 可见图片按物理像素申请高清缩略图，限制缓存总量 | [控制器](plugins/clipboard/src/controller.rs)将图片交给单独的解码线程，锁外处理，失效结果丢弃，不修改历史库 |
| [src/ui/preview.rs](plugins/clipboard/src/ui/preview.rs) | 单行内容与时间列排版，按原始尺寸预先计算图片行高，图片等比居中 | 只在文字或文件组有省略、图片缩小时触发悬停预览。搜索时保留命中片段 |
| [src/ui/panel.rs](plugins/clipboard/src/ui/panel.rs) | 搜索框和类型栏常驻，按需显示固定筛选和多选操作 | 放大镜支持拖窗和右键切换附加操作。收起时保留搜索词和类型，清除固定筛选 |
| [src/ui/placement.rs](plugins/clipboard/src/ui/placement.rs) | 定位浮窗，判断前台，转换本地复制时间 | 跨屏定位和跨日时间文案在此核查 |
| [src/ui/presentation.rs](plugins/clipboard/src/ui/presentation.rs) | 组合历史、详情和文件复核视图 | 右键记录或按 `F2` 打开详情页，提供仅复制、去格式、固定、删除等操作 |

<a id="plugins-2"></a>

#### 截图（plugins/screenshot）

`screenshot.region` 经 Host 的桌面交互许可进入框选编辑器。离线 OCR、二维码和显示器枚举分别由三个随包的原生程序承担，录屏额外使用用户自行确认的 FFmpeg。工具栏的 19 个 SVG 由 `toolbar_icons!` 在编译时嵌入。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](plugins/screenshot/Cargo.toml) | 声明 GPUI、图像编解码、GDI、DWM 和共享录屏工具库依赖 | Rust 构建与下方 CMake 媒体工具构建分开 |
| [README.md](plugins/screenshot/README.md) | 说明分阶段发行的功能、操作方式和验收范围 | 排查功能缺失时核对包版本、离线工具和 FFmpeg |
| [LICENSE](plugins/screenshot/LICENSE) | 保存 LesTool 的版权与 MIT 许可 | 打包到 `licenses/LesTool-MIT.txt` |
| [package/manifest.json](plugins/screenshot/package/manifest.json) | `screenshot.region` 的基础清单，声明 `screen.capture` | 打包脚本据阶段补充版本、说明和资源清单 |
| [package.py](plugins/screenshot/package.py) | `build_package` 生成带文件摘要的清单并调用 SDK 打包 | 按阶段选择工具和许可，排除旧缓存中的编码器 |
| [src/main.rs](plugins/screenshot/src/main.rs) | 安装崩溃记录，开启 DPI 感知，连接 IPC 线程与 `editor::serve` | 会话异常时返回非零退出码 |
| [src/ipc.rs](plugins/screenshot/src/ipc.rs) | `Ticket` 跟踪前台交接、桌面交互、取消、诊断与结果 | 根据版本判断可用阶段，向 Host 成对报告开始和结束 |
| [src/diagnostics.rs](plugins/screenshot/src/diagnostics.rs) | 按执行 ID 和阶段记录异常，安装 panic 钩子 | 故障快照避免带入用户内容及文件路径 |
| [src/geometry.rs](plugins/screenshot/src/geometry.rs) | `Pt`、`Area` 实现选区交并、约束、移动和缩放 | 按物理像素计算，支持负坐标显示器 |
| [src/native.rs](plugins/screenshot/src/native.rs) | Win32 屏幕采集、窗口命中、DIB 位图、鼠标捕获及文件对话框 | 编辑器和实时工具共享，留意混合 DPI 与资源释放 |
| [src/native/clipboard.rs](plugins/screenshot/src/native/clipboard.rs) | `ClipboardImage` 准备 PNG、DIB，另支持复制文字和用 `CF_HDROP` 复制录屏文件 | 图片合成前记录剪贴板序列，等待和清空前复核，写入后不自动重试 |
| [src/native/size_limit.rs](plugins/screenshot/src/native/size_limit.rs) | `limit_window_height` 处理二维码窗的最大高度 | 按当前 DPI 换算，窗口销毁后解除子类化 |
| [src/annotation.rs](plugins/screenshot/src/annotation.rs) | `Tool`、`Mark` 和 GDI+ 绘制形状、序号、文字及马赛克 | 标注锚定冻结帧像素，马赛克采样、预览和合成共用含两端的范围 |
| [src/editor.rs](plugins/screenshot/src/editor.rs) | `Run` 管理一次交互，`Model` 管理选区、手势、撤销和导出 | 完成重选后清除原标注。手势未完成或任务取消时阻止交付 |
| [src/editor/overlay.rs](plugins/screenshot/src/editor/overlay.rs) | 逐屏绘制冻结画面、遮罩、选区控制点和取色放大镜 | 绘制阶段才把物理坐标换为 DIP |
| [src/editor/popup.rs](plugins/screenshot/src/editor/popup.rs) | 贴图、多屏选区和采集控制条共用目标尺寸与首帧绘制流程 | 定位前逐窗启用系统遮蔽或空区域，整组绘制后再显示。遮蔽或首帧失败时回收新窗口 |
| [src/editor/toolbar.rs](plugins/screenshot/src/editor/toolbar.rs) | 组合标注、形状、颜色、识别和保存工具 | 读取 `ticket.phase` 决定可显示的功能 |
| [src/editor/recording_tool.rs](plugins/screenshot/src/editor/recording_tool.rs) | `recording_command` 异步读取并校验已确认的 FFmpeg，启动录屏 | 未配置或配置失效时提示前往截图插件详情，保留选区和标注 |
| [src/live.rs](plugins/screenshot/src/live.rs) | `open` 在录屏与长图之间分流，管理工具窗、工作区和遮蔽 | 核对选区和显示器交集，避免控制条被采入 |
| [src/live/frame.rs](plugins/screenshot/src/live/frame.rs) | 用独立的窄边窗口绘制选区外框 | 边框不接收输入，跨屏时只分配各边缓冲区 |
| [src/live/long.rs](plugins/screenshot/src/live/long.rs) | 管理长截图控制条、拼接状态、结束和取消 | 取得成图后交给长图预览 |
| [src/live/long/capture.rs](plugins/screenshot/src/live/long/capture.rs) | `Settle` 等待滚动画面稳定后采样，驱动拼接 | 通过命令和事件区分采集失败、拼接失败与停止 |
| [src/live/scroll.rs](plugins/screenshot/src/live/scroll.rs) | `Observer` 观察滚轮，`Stitcher` 比较重叠行并消除固定页脚 | 保留原始滚轮事件，限制长图占用并跳过重复帧 |
| [src/live/record.rs](plugins/screenshot/src/live/record.rs) | `Phase` 和 `worker` 协调准备、倒计时、录制、暂停及收尾 | 控制条和预览通过命令请求保存、保留或丢弃 |
| [src/live/record/countdown.rs](plugins/screenshot/src/live/record/countdown.rs) | `Countdown` 在选区中央显示可穿透的倒计时 | 随着录制阶段切换撤销提示 |
| [src/live/record/toolbar.rs](plugins/screenshot/src/live/record/toolbar.rs) | 按录制状态组合计时、暂停、继续和停止按钮 | 命令交给录制线程，过渡期间限制操作 |
| [src/live/record/toolbar/hints.rs](plugins/screenshot/src/live/record/toolbar/hints.rs) | 为窄控制条的两个按钮提供原生窗口外提示 | 取 GPUI 实际命中矩形，随按钮位置更新 |
| [src/live/player.rs](plugins/screenshot/src/live/player.rs) | `Player` 调度录屏预览、跳转、倍速、复制和解码释放 | 复制时保留播放并复用独立副本，另存或丢弃前释放解码器 |
| [src/live/player/toolbar.rs](plugins/screenshot/src/live/player/toolbar.rs) | 显示播放、进度、速度及预览处置控件 | 调用播放器状态与命令接口 |
| [src/media/mod.rs](plugins/screenshot/src/media/mod.rs) | `ocr` 与 `decode_qr` 调用离线工具，解析二进制回复 | 从插件程序旁的 `assets/media` 定位工具，与 `pixels.h` 对齐 |
| [src/media/preview.rs](plugins/screenshot/src/media/preview.rs) | `preview_frame` 获取静帧，`PreviewStream` 解码连续预览帧 | 限制预览尺寸和输入协议，关闭时释放文件 |
| [src/media/preview/tests.rs](plugins/screenshot/src/media/preview/tests.rs) | 验证释放预览时等待解码及读取结束 | 排查录屏文件仍被占用时复核 |
| [src/media/recording.rs](plugins/screenshot/src/media/recording.rs) | `Recording` 选择编码器，录制分段、拼接、保存及清理 MP4 | 核对临时文件归属、异常恢复和丢弃重试 |
| [src/media/recording/display.rs](plugins/screenshot/src/media/recording/display.rs) | `RecordingDisplay` 保存显示器身份与拓扑快照 | 设备变化时重新核对采集目标 |
| [src/views.rs](plugins/screenshot/src/views.rs) | `Pin` 管理[钉图](plugins/screenshot/README.md#钉图的显示与操作)，`LongView` 预览长截图 | 普通钉图后台合成与切块，长图复用预览图块。开窗和交付前核验取消与归属 |
| [src/views/pin_input.rs](plugins/screenshot/src/views/pin_input.rs) | 只接收本钉图窗口的鼠标捕获与屏幕变化通知 | Fast 管理鼠标捕获，按最新坐标合并移动，失焦或捕获丢失时中断 |
| [src/views/pin_layout.rs](plugins/screenshot/src/views/pin_layout.rs) | 物理像素尺寸、长图初始适配与跨屏位置恢复 | 按各屏工作区保留可拖动区域，显示缩放与原图输出分离 |
| [src/views/recognition.rs](plugins/screenshot/src/views/recognition.rs) | `OcrView` 和 `QrView` 展示识别行、二维码文字及链接 | 结果复制和打开网页使用原生接口 |
| [tools/prepare_media.py](plugins/screenshot/tools/prepare_media.py) | 准备模型、ONNX Runtime、ZXing、运行库和许可，构建辅助程序 | 生成 `target/screenshot-third-party` 下的媒体清单供打包 |
| [tools/vision/CMakeLists.txt](plugins/screenshot/tools/vision/CMakeLists.txt) | 定义 C++20 的 OCR、二维码和显示器三个可执行目标 | 由媒体准备脚本注入第三方库位置 |
| [tools/vision/displays.cpp](plugins/screenshot/tools/vision/displays.cpp) | 关联 DXGI 输出序号与 GDI 显示区域 | 输出序号不可用时以负值提示切换采集方式 |
| [tools/vision/ocr.cpp](plugins/screenshot/tools/vision/ocr.cpp) | 用 ONNX 模型检测文字区域、方向和识别文本 | 输出行框和文字，核对模型与字符字典版本 |
| [tools/vision/qr.cpp](plugins/screenshot/tools/vision/qr.cpp) | 将图像灰度化并通过 ZXing 读取二维码 | 反色及缩放重试，结果经标准输出回传 |
| [tools/vision/pixels.h](plugins/screenshot/tools/vision/pixels.h) | 定义图像尺寸、RGBA 输入和带长度的输出格式 | OCR 与二维码程序共用，修改时同步 Rust 读写端 |
| [src/toolbar_icons.rs](plugins/screenshot/src/toolbar_icons.rs) | `ToolbarIcon` 和 `ScreenshotAssets` 注册编译期 SVG | 未命中的资源交给 GPUI Kit，图形颜色由控件提供 |
| [assets/toolbar/LICENSE-LUCIDE.txt](plugins/screenshot/assets/toolbar/LICENSE-LUCIDE.txt) | 保留 Lucide 与 Feather 衍生图形许可 | 随包输出 `licenses/Lucide.txt` |
| [assets/toolbar/NOTICE.txt](plugins/screenshot/assets/toolbar/NOTICE.txt) | 记录 LesTool 图形来源、授权及视框处理 | 随包输出 `licenses/toolbar-NOTICE.txt` |
| [assets/toolbar/shapes.svg](plugins/screenshot/assets/toolbar/shapes.svg) | 形状选择入口 | 工具栏的 `Shapes`，关联最近使用的形状 |
| [assets/toolbar/square.svg](plugins/screenshot/assets/toolbar/square.svg) | 矩形标注图形 | 形状选项 `Tool::Rect` |
| [assets/toolbar/circle.svg](plugins/screenshot/assets/toolbar/circle.svg) | 椭圆标注图形 | 形状选项 `Tool::Ellipse` |
| [assets/toolbar/arrow.svg](plugins/screenshot/assets/toolbar/arrow.svg) | 箭头标注图形 | 标注工具 `Tool::Arrow` |
| [assets/toolbar/pen.svg](plugins/screenshot/assets/toolbar/pen.svg) | 画笔标注图形 | 自由绘制 `Tool::Pen` |
| [assets/toolbar/text.svg](plugins/screenshot/assets/toolbar/text.svg) | 文字标注图形 | 文字输入 `Tool::Text` |
| [assets/toolbar/badge.svg](plugins/screenshot/assets/toolbar/badge.svg) | 序号标注图形 | 编号标记 `Tool::Badge` |
| [assets/toolbar/mosaic.svg](plugins/screenshot/assets/toolbar/mosaic.svg) | 马赛克图形 | 遮盖工具 `Tool::Mosaic` |
| [assets/toolbar/undo.svg](plugins/screenshot/assets/toolbar/undo.svg) | 撤销图形 | 编辑历史中的 `Undo` |
| [assets/toolbar/redo.svg](plugins/screenshot/assets/toolbar/redo.svg) | 重做图形 | 编辑历史中的 `Redo` |
| [assets/toolbar/ocr.svg](plugins/screenshot/assets/toolbar/ocr.svg) | 文字识别图形 | 第二阶段起显示的 `Ocr` |
| [assets/toolbar/long.svg](plugins/screenshot/assets/toolbar/long.svg) | 滚动长截图图形 | 第三阶段起显示的 `Long` |
| [assets/toolbar/record.svg](plugins/screenshot/assets/toolbar/record.svg) | 启动录屏图形 | 第四阶段起显示的 `Record` |
| [assets/toolbar/pause.svg](plugins/screenshot/assets/toolbar/pause.svg) | 暂停与继续图形 | 录屏控制条按阶段切换命令 |
| [assets/toolbar/stop.svg](plugins/screenshot/assets/toolbar/stop.svg) | 停止录屏图形 | 录屏控制条的 `Stop` |
| [assets/toolbar/pin.svg](plugins/screenshot/assets/toolbar/pin.svg) | 钉图图形 | 编辑器的 `Pin` 打开钉图窗 |
| [assets/toolbar/save.svg](plugins/screenshot/assets/toolbar/save.svg) | 另存图形 | 编辑器的 `Save` 打开保存对话框 |
| [assets/toolbar/cancel.svg](plugins/screenshot/assets/toolbar/cancel.svg) | 取消图形 | 编辑器的 `Cancel` 使用较小指示图标尺寸 |
| [assets/toolbar/check.svg](plugins/screenshot/assets/toolbar/check.svg) | 确认并复制图形 | 编辑器的 `Check` 提交到剪贴板 |

<a id="plugins-3"></a>

#### 脚本动作（plugins/script-actions）

Host 将 `script-actions.manage` 导航到[内嵌编辑器](#libs-script-editor)，按脚本 ID 和修订提交 `script-actions.run`。插件持有脚本库、处理导入导出并管理子进程，向前台应用发送按键则交给 Host。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](plugins/script-actions/Cargo.toml) | 声明共享编辑器、压缩、摘要及 Win32 依赖 | [发布构建](scripts/release_build.py)通过直接依赖 `gpui-kit` 识别需要核验 GPUI 后端的插件 |
| [README.md](plugins/script-actions/README.md) | 说明四类动作、环境、执行模式与包交换 | 检查脚本修订、运行权限及导入兼容性时先读 |
| [package/manifest.json](plugins/script-actions/package/manifest.json) | 声明管理和执行动作、默认图标及目录与按键权限 | `revision` 和 `chord` 与 Host 执行校验配套 |
| [src/main.rs](plugins/script-actions/src/main.rs) | 优先处理 `helper_entry`，常规模式启动会话，收到 `Event::Open` 后初始化独立窗口 | 辅助进程与插件进程共用可执行文件 |
| [src/exchange.rs](plugins/script-actions/src/exchange.rs) | `read_sources` 分流原生文件与包，限制输入并提供原子写入 | 导入先生成 `Candidate`，预览后才写库 |
| [src/exchange/archive.rs](plugins/script-actions/src/exchange/archive.rs) | `Archive` 校验 ZIP32 头、成员路径和压缩方式 | 成员按限额读到内存，不以包内路径直接落盘 |
| [src/exchange/format.rs](plugins/script-actions/src/exchange/format.rs) | 读写动作包清单、附件摘要和图标引用 | v1 脚本、v2 快捷键、v3 图标、v4 配色，按内容选择版本 |
| [src/exchange/native.rs](plugins/script-actions/src/exchange/native.rs) | 识别脚本编码与正文，读取附件和导出原生脚本 | 与文件名规则、解释器选择和大小限制配套 |
| [src/runner.rs](plugins/script-actions/src/runner.rs) | `run` 校验脚本并按静默、提权或独立运行分流 | `RunResult` 区分退出码、输出和截断，快捷键交给 Host |
| [src/runner/capture.rs](plugins/script-actions/src/runner/capture.rs) | 在 Windows 作业对象中启动子进程，用管道收集有限输出 | 涉及参数转义、取消和标准流解码时核查 |
| [src/runner/elevated_temp.rs](plugins/script-actions/src/runner/elevated_temp.rs) | `ElevatedTemp` 创建受保护的提权临时目录 | 避免 UAC 确认后内联脚本被其他进程篡改 |
| [src/runner/helper.rs](plugins/script-actions/src/runner/helper.rs) | 处理 `--lesportal-script-worker`，负责辅助启动与管道交接 | 校验父进程，配合提权和独立终端模式 |
| [src/runner/leases.rs](plugins/script-actions/src/runner/leases.rs) | `AssetLeases` 持有并跨进程传递受管文件句柄 | 确保任务执行期间旧修订依赖仍可用 |
| [src/runner/prepare.rs](plugins/script-actions/src/runner/prepare.rs) | `prepare` 构造 `Spec`，处理解释器、编码、参数及临时脚本 | 静默和辅助执行共用，`ScriptFile` 负责释放 |
| [src/session.rs](plugins/script-actions/src/session.rs) | `Session` 调度命令、窗口、运行任务与用户操作 | 所有分支最终回送执行结果或错误 |
| [src/session/wire.rs](plugins/script-actions/src/session/wire.rs) | `Wire` 连接 Host 管道，协商特性并读写帧 | 校验运行时标识与会话代际 |
| [src/session/catalog.rs](plugins/script-actions/src/session/catalog.rs) | 保存、删除和同步动态动作目录，处理 Host 确认 | `Pending` 区分编辑后运行、导入与重试 |
| [src/session/icon_history_sync.rs](plugins/script-actions/src/session/icon_history_sync.rs) | `IconHistorySync` 合并本次修改和未确认的历史，按请求和脚本库代次核对回执 | 分开确认动作图标和历史，隔离结果不明的旧记录 |
| [src/session/cleanup.rs](plugins/script-actions/src/session/cleanup.rs) | 安排已淘汰资产清理，失败后重试 | 协调编辑、运行及清理任务的先后次序 |
| [src/session/embedded.rs](plugins/script-actions/src/session/embedded.rs) | 挂载内嵌编辑器，接收输入并传送分段事件 | 独立窗口与内嵌页并存时同步另一端 |
| [src/session/embedded_output.rs](plugins/script-actions/src/session/embedded_output.rs) | `Output` 将库和事件排队并分段发送 | 按末片确认更新页面历史，遵守协议大小上限并记录过大条目 |
| [src/session/execution.rs](plugins/script-actions/src/session/execution.rs) | `start_job` 发起执行，`finish_job` 或 `finish_shortcut` 收尾 | 按执行 ID 关联取消、输出预览及回执 |
| [src/session/transfer.rs](plugins/script-actions/src/session/transfer.rs) | 调度导入预览、应用与导出后台任务 | 管理预览令牌及停止时未完成的写入 |
| [src/store.rs](plugins/script-actions/src/store.rs) | `Store` 打开脚本库，管理修订、来源、环境与提交 | 生成供 Host 同步的目录，运行前按修订取得定义 |
| [src/store/assets.rs](plugins/script-actions/src/store/assets.rs) | `ManagedFile` 记录受管附件槽位、文件名和摘要 | 导入时暂存附件，校验后交给库提交 |
| [src/store/collection.rs](plugins/script-actions/src/store/collection.rs) | `collect_retired` 回收不再使用的受管附件 | 检查引用、磁盘身份与额外数据流，保护外部文件 |
| [src/store/collection_tests.rs](plugins/script-actions/src/store/collection_tests.rs) | 验证在用修订、修改过的文件和外部文件留存 | 变更淘汰或句柄规则时核查 Windows 条件测试 |
| [src/store/icons.rs](plugins/script-actions/src/store/icons.rs) | 准备图标变更、控制传输大小并确认 Host 快照 | 导入时区分当前显示值与待同步变更 |
| [src/store/imports.rs](plugins/script-actions/src/store/imports.rs) | `plan_import` 预览冲突，`apply_import` 提交选择，`export_item` 整理导出 | 核对指纹、受管路径及目标位置 |
| [src/store/imports/resolution.rs](plugins/script-actions/src/store/imports/resolution.rs) | 重建可移植定义，匹配解释器并应用路径修复 | 处理导入机器缺少环境或附件的情况 |
| [src/store/references.rs](plugins/script-actions/src/store/references.rs) | `References` 从脚本、参数和环境解析对附件的引用 | 运行时决定持有哪些句柄，清理时决定保护哪些文件 |

<a id="plugins-4"></a>

#### 智能搜索（plugins/smart-search）

`search.smart` 优先处理面板正文，再取选区。`recognize` 先判断是否有明确的本地操作或目标网址，仅普通查询依赖用户指定的搜索引擎。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](plugins/smart-search/Cargo.toml) | 声明正则、URL 解析、GPUI 和 Shell 依赖 | 改网址解析或资源管理器调用时核对功能开关 |
| [README.md](plugins/smart-search/README.md) | 说明引擎模板、可识别输入及隐私范围 | 自定义引擎使用单个 `{q}`，启动时读取配置 |
| [package/manifest.json](plugins/smart-search/package/manifest.json) | 声明面板正文、`context.selection` 和引擎设置 | 动作输入标记为敏感，可并行执行 |
| [src/main.rs](plugins/smart-search/src/main.rs) | 连接会话线程与 GPUI 窗口，定义 `Failure` | 保留失败步骤与可用的系统错误码 |
| [src/session.rs](plugins/smart-search/src/session.rs) | `Session` 握手，`start` 分流调用，`Ticket` 回报结果 | 取消执行后通知对应窗口结束 |
| [src/route.rs](plugins/smart-search/src/route.rs) | `recognize` 生成路径、网址、分享、视频、DOI、计算等 `Plan` | 修改优先级需兼顾数字 DOI 与除法，引擎替换后校验来源 |
| [src/calc.rs](plugins/smart-search/src/calc.rs) | `Parser` 递归解析表达式，`calculate` 筛除疑似标识符 | 识别失败与无效算式走不同分支 |
| [src/native.rs](plugins/smart-search/src/native.rs) | `open_web`、`reveal`、`copy` 对接系统浏览器、文件定位与剪贴板 | 路径定位需排除设备名等不适合打开的目标 |
| [src/ui.rs](plugins/smart-search/src/ui.rs) | `Search` 管理输入、结果、复制与再次提交 | 通过 `Ticket` 反馈错误和最终操作 |

<a id="plugins-5"></a>

#### 翻译（plugins/translation）

`translation.open` 将原文交给勾选的服务。平台 AI 走 Host，插件直接请求 UApiPro、B站翻译、慕名 API 中转的腾讯翻译君及 MyMemory。普通构建和正式发行共用一份清单。Host 和本插件各自链接[翻译偏好库](#libs-translation-preferences)，调整来源时要同时核对两端。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](plugins/translation/Cargo.toml) | 定义 `public-release` 特性及异步 HTTPS、SDK、窗口依赖 | 核对 Host 启用的特性与插件发行目标 |
| [README.md](plugins/translation/README.md) | 说明公开来源选择、原文取得方式及联网范围 | 排查未发请求时先看是否选择了来源 |
| [package/manifest.json](plugins/translation/package/manifest.json) | `Session::connect` 嵌入的翻译清单 | 要求 `translation.sources.public.v1` 和 `translation.sources.extra.v1` |
| [src/main.rs](plugins/translation/src/main.rs) | 启动会话线程与翻译窗口 | 会话与窗口通过两个通道传递操作和事件 |
| [src/bridge.rs](plugins/translation/src/bridge.rs) | 定义 `UiAction`、`UiEvent` 和 `RequestError` | 区分执行、请求及来源，防止旧结果覆盖新查询 |
| [src/session.rs](plugins/translation/src/session.rs) | `Session` 管理握手、再次激活、取消与 `start_ai` | 平台 AI 通过 Host 处理，其他来源交给 `lookup` |
| [src/session/lookup.rs](plugins/translation/src/session/lookup.rs) | `start_lookup` 启动异步直连查询，`advance_lookup` 取回结果 | 共用 Tokio 运行时，按来源上报错误 |
| [src/session/diagnostics.rs](plugins/translation/src/session/diagnostics.rs) | `record` 记失败信息，`ai_message` 生成可见提示 | 核对执行标识、失败步骤与系统码 |
| [src/translation.rs](plugins/translation/src/translation.rs) | `messages` 构造 AI 消息，`parse` 校验方向、释义、例句和备选译文 | 限制 UTF-16 原文长度和响应体，修改格式需同步提示词 |
| [src/http.rs](plugins/translation/src/http.rs) | `send` 和 `exchange` 管理 HTTPS 连接、超时和响应上限 | 供直连服务复用，取消查询时终止连接任务 |
| [src/uapi.rs](plugins/translation/src/uapi.rs) | `translate` 选择目标语言并解析 UApiPro 返回值 | 原文上限为 3,000 个字符 |
| [src/providers.rs](plugins/translation/src/providers.rs) | B站翻译、腾讯翻译君和 MyMemory 的请求和回复校验 | 四个免密钥来源共用 `Direction::targets_english`。MyMemory 仅发送单段、最多 500 字节的原文 |
| [src/ui.rs](plugins/translation/src/ui.rs) | `TranslationWindow` 管理原文、方向、重复提交保护、按来源重试和窗口复用 | 切换来源或原文时使过期结果失效 |
| [src/ui/actions.rs](plugins/translation/src/ui/actions.rs) | 复制单条或全部译文并反馈操作结果 | 操作前核对当前结果，系统调用失败保留错误码 |
| [src/ui/placement.rs](plugins/translation/src/ui/placement.rs) | 按鼠标所在屏幕居中，恢复最小化窗口 | 配合再次唤起时的前台检查 |
| [src/ui/presentation.rs](plugins/translation/src/ui/presentation.rs) | 原文固定、来源定位与折叠、双栏对照 | 右侧来源索引与滚动子项一一对应，两栏分别滚动 |
| [src/ui/presentation/navigation.rs](plugins/translation/src/ui/presentation/navigation.rs) | 来源状态、滚动高亮与定位 | 按可见来源计算跳转位置，未开启的 AI 可单独展开设置说明 |
| [src/ui/presentation/anchor.rs](plugins/translation/src/ui/presentation/anchor.rs) | 记录上次来源顺序和请求状态，补偿上方异步结果造成的位移 | 保留用户滚动、跳转和双栏各自的位置 |
| [src/ui/toolbar.rs](plugins/translation/src/ui/toolbar.rs) | 方向选择、原文收展、提交和窗口按钮 | 只有工具栏留白接收拖动 |
| [src/ui/reading.rs](plugins/translation/src/ui/reading.rs) | 长译文按句群分段、列表和标题排版 | 仅改变展示，复制保留原始文字 |

<a id="plugins-6"></a>

#### 音量混音器（plugins/volume）

`volume.mixer` 在指针附近开关浮窗。`MixerView` 刷新默认多媒体输出及活动音频会话，写入时再次核对设备和会话身份。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](plugins/volume/Cargo.toml) | 声明 Core Audio、COM 及窗口消息接口 | 音频接口与窗口操作分别使用 `windows`、`windows-sys` |
| [README.md](plugins/volume/README.md) | 记录设备、应用、静音和滚轮交互范围 | 实机核对按此区分调音与滚动列表 |
| [package/manifest.json](plugins/volume/package/manifest.json) | 注册 `volume.mixer` 及前台交接 | 允许两次并行调用以支持再次唤起关闭浮窗 |
| [src/main.rs](plugins/volume/src/main.rs) | 启动会话和混音器窗口循环 | 线程启停与 `session`、`window` 配对 |
| [src/session.rs](plugins/volume/src/session.rs) | `Session` 接收调用，处理前台交接、取消和结果 | 以执行 ID 匹配窗口回执 |
| [src/window.rs](plugins/volume/src/window.rs) | `Popup` 管理单个浮窗和第二次调用，协调层级、尺寸及关闭 | `Inspect` 在同一轮采样并更新列表和窗口高度，原生定位在 GPUI 更新外执行 |
| [src/window/outside.rs](plugins/volume/src/window/outside.rs) | `Watch` 侦测窗口外点击 | 覆盖点击任务栏等不改变前台的情况，关闭后解除监听 |
| [src/placement.rs](plugins/volume/src/placement.rs) | `Anchor` 按指针及 DPI 定位，处理临时置顶与恢复 | 与命令面板切换时核对前台及层级 |
| [src/audio.rs](plugins/volume/src/audio.rs) | `AudioMixer` 汇总设备与应用音量并执行 `Change` | `Target` 带设备和会话实例，避免复用 PID 时误写 |
| [src/audio/native.rs](plugins/volume/src/audio/native.rs) | `Apartment` 管理 COM，枚举活动会话、进程路径和设备名 | 供混音器读取，注意系统分配的字符串生命周期 |
| [src/view.rs](plugins/volume/src/view.rs) | `MixerView` 绘制设备、应用、静音和滑块，响应滚轮 | 设备行固定，应用列表滚动，写入结果由音频层返回 |
| [src/diagnostics.rs](plugins/volume/src/diagnostics.rs) | 记录音频异常及未知应用信息 | 排查会话枚举失败时对照步骤与 HRESULT |

<a id="plugins-7"></a>

#### 窗口置顶（plugins/window-topmost）

该插件没有独立窗口。SDK 将请求发给 Host，当前目标、窗口归属标记和单窗口置顶规则由 Host 的 `desktop/foreground/topmost.rs` 管理。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](plugins/window-topmost/Cargo.toml) | 声明 SDK 运行库和 JSON 依赖 | 无窗口插件也执行工作区 UI 构建检查 |
| [README.md](plugins/window-topmost/README.md) | 说明重复调用、切换目标与重启后的规则 | 排查时区分应用自行置顶和 Host 管理的置顶 |
| [package/manifest.json](plugins/window-topmost/package/manifest.json) | 注册 `window.topmost.toggle`、三种入口和前台置顶权限 | 与 Host 提供的 `windows.foregroundTopmost` 能力配套 |
| [src/main.rs](plugins/window-topmost/src/main.rs) | `WindowTopmost::invoke` 调用 `toggle_foreground_topmost` | `serve` 嵌入清单并将布尔状态与提示文字回送 Host |

<a id="plugins-8"></a>

#### 快速预览（plugins/quick-preview）

[Host](crates/host/src/library/quick_preview.rs) 确定空格入口可用后，向 `preview.file` 传入本次视图的文件路径和当前索引。插件在本地读取内容，关闭时返回最后查看的索引。

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](plugins/quick-preview/Cargo.toml) | 声明协议、共享界面、解码和 Windows API 依赖 | 构建时执行工作区 UI 检查 |
| [README.md](plugins/quick-preview/README.md) | 说明空格入口、窗口操作和格式限制 | 与 Host 过滤和插件设置同步 |
| [package/manifest.json](plugins/quick-preview/package/manifest.json) | 声明快捷键入口、预览窗口和插件设置 | 文件路径列表标为敏感参数 |
| [src/main.rs](plugins/quick-preview/src/main.rs) | 初始化 DPI 和会话线程 | 主线程运行窗口事件循环 |
| [src/session.rs](plugins/quick-preview/src/session.rs) | 处理协议握手、调用、前台交接和取消 | 按执行编号关联窗口回执 |
| [src/placement.rs](plugins/quick-preview/src/placement.rs) | 计算源屏幕上的窗口位置，控制置顶和系统打开、定位 | 默认应用只允许打开指定类型 |
| [src/toolbar.rs](plugins/quick-preview/src/toolbar.rs) | 统一预览图标按钮和按需显示的跳转输入框 | 窗口组织文件操作，内容视图提供格式工具，播放控制保留在画面下方 |
| [src/window.rs](plugins/quick-preview/src/window.rs) | 校验输入，创建和替换预览窗口 | 核对前台来源，完成时取当前索引 |
| [src/window/pane.rs](plugins/quick-preview/src/window/pane.rs) | 文件信息、切换、工具栏和窗口按键 | 内容视图先处理查找、跳页等按键 |
| [src/window/copy.rs](plugins/quick-preview/src/window/copy.rs) | 从已显示图块生成 Windows 剪贴板位图 | 写入前核对剪贴板序号 |
| [src/view.rs](plugins/quick-preview/src/view.rs) | 管理后台加载、错误提示、内容视图和序号跳转 | 切换后丢弃过时结果，PDF 和 Office 共用跳转输入 |
| [src/view/picture.rs](plugins/quick-preview/src/view/picture.rs) | 图片缩放、旋转、拖动和长图阅读 | 旋转保留动画帧 |
| [src/view/media.rs](plugins/quick-preview/src/view/media.rs) | 播放、静音与进度控制 | 按当前选择接收状态和视频画面，复用图片显示组件 |
| [src/view/pdf.rs](plugins/quick-preview/src/view/pdf.rs) | 连续滚动、页码跳转和缩放 | 按可见范围请求页面并回收缓存 |
| [src/view/text.rs](plugins/quick-preview/src/view/text.rs) | 只读文本、查找、Markdown 和 Office 阅读 | 分段、工作表和幻灯片切换后重新加载 |
| [src/view/text/grid.rs](plugins/quick-preview/src/view/text/grid.rs) | 排列 Markdown 和 Office 表格，按需绘制工作表和压缩包清单 | 表头与正文共用列宽，可横向滚动，日期和目录的简写仅用于展示 |
| [src/content.rs](plugins/quick-preview/src/content.rs) | 复核本地路径和文件属性，按格式分派读取 | 普通文件和 Markdown 插图共用路径检查 |
| [src/content/archive.rs](plugins/quick-preview/src/content/archive.rs) | 汇总压缩包目录，生成虚拟表格和可查找的文本 | 名称只用于展示，不解析成磁盘路径，限制条目数和总长度 |
| [archive/zip.rs](plugins/quick-preview/src/content/archive/zip.rs) · [seven.rs](plugins/quick-preview/src/content/archive/seven.rs) · [rar.rs](plugins/quick-preview/src/content/archive/rar.rs) | 读取 ZIP 中央目录、7Z 目录头和 RAR 分块头 | 使用已有只读句柄，不提取文件，不寻找其他卷 |
| [src/content/picture.rs](plugins/quick-preview/src/content/picture.rs) | 解码位图、GIF 动画和 SVG | 限制输入、像素及帧数，禁止 SVG 引用图片 |
| [src/content/document.rs](plugins/quick-preview/src/content/document.rs) | 使用 Windows PDF 接口渲染指定页 | 输入为内存字节，输出单页图像和页数 |
| [src/content/media.rs](plugins/quick-preview/src/content/media.rs) | 在后台线程管理 Windows MediaPlayer | 只使用本地流，切换或关闭时停止播放并释放资源 |
| [src/content/media/header.rs](plugins/quick-preview/src/content/media/header.rs) | 检查 MP3、WAV、MP4 与 MOV 的文件头和数据引用 | 跳过媒体负载，拒绝外部引用 |
| [src/content/media/fallback.rs](plugins/quick-preview/src/content/media/fallback.rs) | 系统没有提供首帧时按需启用备用解码 | 按已解码帧推进，控制系统音轨、暂停、跳转和重播 |
| [src/content/media/external.rs](plugins/quick-preview/src/content/media/external.rs) | 通过已验证的文件句柄调用本地 FFmpeg | 限制输入协议、帧大小及队列长度，退出时回收解码作业 |
| [src/content/media/stream.rs](plugins/quick-preview/src/content/media/stream.rs) | 将已验证的文件句柄适配为只读随机访问流 | 共享句柄的定位和读取在同一把锁内完成 |
| [src/content/media/video.rs](plugins/quick-preview/src/content/media/video.rs) | 获取系统解码的视频帧 | 保持宽高比并限制输出像素 |
| [src/content/office.rs](plugins/quick-preview/src/content/office.rs) | 区分 Open XML 文档与旧版复合文件，汇总阅读和查找内容 | 限制 XML、插图与阅读内容，忽略外部链接 |
| [src/content/office/archive.rs](plugins/quick-preview/src/content/office/archive.rs) | 按需读取内存中的 ZIP 部件 | 核对目录、局部头、解压预算、长度和 CRC |
| [src/content/office/compound.rs](plugins/quick-preview/src/content/office/compound.rs) | 通过 Windows 结构化存储只读访问内存中的复合文件 | 只读指定数据流，限制大小并识别加密包 |
| [src/content/office/xls.rs](plugins/quick-preview/src/content/office/xls.rs) | 从 Excel 97–2003 工作簿读取可见工作表 | 解析 BIFF8 记录，共用表格预览 |
| [src/content/office/ppt.rs](plugins/quick-preview/src/content/office/ppt.rs) | 从 PowerPoint 97–2003 演示文稿提取幻灯片文字 | 依照当前版本的幻灯片顺序读取，不展示备注 |
| [src/content/office/word.rs](plugins/quick-preview/src/content/office/word.rs) | 提取 Word 正文、标题、列表、表格和插图 | 按内容分段，跳过删除内容和字段指令 |
| [src/content/office/excel.rs](plugins/quick-preview/src/content/office/excel.rs) | 提取可见工作表中的单元格值、行号和列标 | 读取共享字符串和缓存值，不执行公式 |
| [src/content/office/slides.rs](plugins/quick-preview/src/content/office/slides.rs) | 按演示顺序读取指定幻灯片 | 提取标题、正文、表格和内嵌位图 |
| [src/content/text.rs](plugins/quick-preview/src/content/text.rs) | 识别编码并分段读取文本 | 分段边界避开多字节字符 |
| [src/content/highlight.rs](plugins/quick-preview/src/content/highlight.rs) | 生成基础词法高亮范围 | 源码和 Markdown 代码块复用 |
| [src/content/markup.rs](plugins/quick-preview/src/content/markup.rs) | 将 Markdown 转为阅读块 | 相对插图限制目录、数量和像素 |

<a id="plugins-9"></a>

#### 文件解锁器（plugins/file-unlocker）

[Host](crates/host/src/library/file_unlocker.rs) 为 `unlock.inspect` 准备本次输入。插件按需启动，先查目标与进程的关联，再由用户决定是否处理。[选中项与处理权限](docs/04_插件开发规范/插件开发与分发.md#文件解锁器的调用范围)

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Cargo.toml](plugins/file-unlocker/Cargo.toml) · [package/manifest.json](plugins/file-unlocker/package/manifest.json) | 插件依赖、构建检查、动作和窗口 | 三个敏感输入均可省略，处理操作另行核对权限 |
| [README.md](plugins/file-unlocker/README.md) | 选择目标、辨认占用与处理故障 | 区分占用消失、程序退出和文件操作完成 |
| [src/main.rs](plugins/file-unlocker/src/main.rs) · [src/session.rs](plugins/file-unlocker/src/session.rs) · [src/window.rs](plugins/file-unlocker/src/window.rs) | 分流管理员复查，处理会话、前台交接和取消 | 核对执行编号与窗口归属，取消后不得沿用旧确认 |
| [src/ui.rs](plugins/file-unlocker/src/ui.rs) | `Unlocker` 管理当前目标、选中项、筛选和分组 | 多选时先选一个目标。切换目标时清理旧状态 |
| [ui/render.rs](plugins/file-unlocker/src/ui/render.rs) | 选择目标、接收拖放，处理键盘与确认页切换 | 输入法组字时不拦截选字，长按快捷键不重复操作 |
| [ui/results.rs](plugins/file-unlocker/src/ui/results.rs) | 实色检查页、关系图与列表切换、筛选、缩放和原目标菜单 | 区分整次检查统计与当前匹配的关联，窄窗口可切换详情 |
| [src/presentation.rs](plugins/file-unlocker/src/presentation.rs) | 从检查结果生成图标、大小与短名称 | 只缩短展示标签，详情与操作使用完整名称和路径 |
| [ui/details.rs](plugins/file-unlocker/src/ui/details.rs) | 从目录、资源、进程或具体关联查看详情 | 区分程序实例、原始目标与当前查看的资源 |
| [ui/prompt.rs](plugins/file-unlocker/src/ui/prompt.rs) | 文件操作输入与影响说明、进程确认和管理员复查提示 | 确认前显示实际处理范围，避免把单条关联误解为单独关闭一个文件 |
| [ui/task.rs](plugins/file-unlocker/src/ui/task.rs) | 提交检查、处理确认与接收后台结果 | 核对当次请求和授权，按文件及进程身份恢复选中项，分别呈现操作结果与复查结果 |
| [src/scan.rs](plugins/file-unlocker/src/scan.rs) | `Walker` 限时遍历目标及子目录，汇总 `Scan` 与 `Lock` | 将批次线索缩小到具体路径，记录权限、时间和数量限制 |
| [scan/local.rs](plugins/file-unlocker/src/scan/local.rs) | `open_target` 逐级核对本地路径，`users` 查询单个文件或目录的使用方 | 跳过重解析点和离线项目，文件操作前重新核对卷和文件标识 |
| [scan/process.rs](plugins/file-unlocker/src/scan/process.rs) | `Instance` 核对进程存活、创建时间和程序路径 | 用 Restart Manager 补查普通文件，核实模块加载情况，不按 PID 推断进程身份 |
| [src/elevation.rs](plugins/file-unlocker/src/elevation.rs) | 为当前目标发起一次只读管理员复查 | 同一程序通过本机管道传递请求和结果，拒绝授权时保留原结果 |
| [src/graph.rs](plugins/file-unlocker/src/graph.rs) · [graph/groups.rs](plugins/file-unlocker/src/graph/groups.rs) · [graph/layout.rs](plugins/file-unlocker/src/graph/layout.rs) | 组织目录、资源、程序实例和关联线 | 按目录、类型和使用方分组，关系过多时改看列表 |
| [src/actions.rs](plugins/file-unlocker/src/actions.rs) | 切换窗口、请求关闭、结束进程或重启资源管理器 | 复核进程创建时间、当前引用和保护状态，操作作用于整个进程 |
| [src/files.rs](plugins/file-unlocker/src/files.rs) | 原目标重命名、同卷移动、复制或移入回收站 | 核对文件身份与目标路径，不覆盖同名项目，复制未完成时保留已完成部分 |

<a id="script-files"></a>

### 11.5　构建与维护脚本（scripts）

从 [发布路径](#release) 选择入口。脚本按工作流程排列，区分只读、生成、本机同步和对外发布。下表共 35 个文件。

#### 审批和本机工具

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Review-UiPolicy.ps1](scripts/Review-UiPolicy.ps1) | 维护者独立审查并签署策略输入 | 普通构建和 CI 不签发新审批 |
| [Install-UiTrust.ps1](scripts/Install-UiTrust.ps1) | 安装已审查的验证器、检查器与提交钩子 | 源码更新后要核对安装基线，不能只替换工作树脚本 |
| [Enable-UiGate.ps1](scripts/Enable-UiGate.ps1) | 核实默认分支能产生所需检查，再配置远端规则 | 带 `-Enable` 会改变仓库合并条件，日常检查无需执行 |
| [Update-Desktop.ps1](scripts/Update-Desktop.ps1) | 按工作区配置分派公开版部署或旧自用版同步 | `-DebugOnly` 仅更新独立调试入口 |
| [check_architecture.py](scripts/check_architecture.py) | 核对应用与五类 SDK 模板的本地依赖、窗口反馈的代码边界 | `ARCH001` 禁止 Host 依赖插件，`ARCH005` 禁止共享库反向依赖应用，`ARCH007`～`ARCH026` 检查主程序与官方插件反馈。修改检查规则需独立审核 |
| [daily_install.py](scripts/daily_install.py) | 识别程序与实际库、核验公开构建、备份及原位更新 | `.lesportal-daily.json` 只留本机，程序摘要变化需核实 |
| [daily_plugins.py](scripts/daily_plugins.py) | 确定指定插件的更高版本，准备离线增量与完整签名目录 | 复用已签 ZIP，不向 GitHub 上传 |
| [sync_official.py](scripts/sync_official.py) | `sync` 核验并同步本机离线官方目录 | 只处理旁挂目录，安装记录由 Host 维护 |
| [Start-DebugPortable.ps1](scripts/Start-DebugPortable.ps1) | 准备或更新并启动独立 Debug 便携环境 | 保留专用入口文件名和独立库，显式调试才使用 |
| [Trace-RightClick.cmd](scripts/Trace-RightClick.cmd) | 设置跟踪开关并校对本次启动产生的右键日志 | 需要用户实机操作，检查现有会话及日志 PID |
| [Sync-PrototypeTheme.py](scripts/Sync-PrototypeTheme.py) | 将 Kit 主题集嵌入离线 HTML 原型 | 只更新 archive/设计原型 中的主题快照，页面以共享主题为准 |

#### 单包、示例与便携构建

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [Package-Plugin.ps1](scripts/Package-Plugin.ps1) | 用清单、EXE 与 SDK 校验并生成单插件 ZIP | 区分 DevVersion 和正式投放，目标 ZIP 必须是新文件 |
| [publish-local-plugin.py](scripts/publish-local-plugin.py) | 识别正式 ZIP 并投放到已开启的本机 Release 收件箱 | 投放完成仍要查数据库及 Host 回执 |
| [package-dev-plugin.py](scripts/package-dev-plugin.py) | 计算下一个开发版本，构建后投放 Debug | 读取调试库版本，不能替代正式包 |
| [Package-M1.ps1](scripts/Package-M1.ps1) | M1 兼容入口，转调 `Package-Portable.ps1 -Milestone M1` | 历史复现依赖此命令名 |
| [Package-Portable.ps1](scripts/Package-Portable.ps1) | 制作 M1～M4 便携包和可选运行时样例 | 按参数加入 A/B/C 样例、插件和 SDK |
| [portable-plugins.json](scripts/portable-plugins.json) | 自定义便携预装清单，空数组代表空平台 | 与正式签名官方目录分开维护 |
| [portable_host.py](scripts/portable_host.py) | `package_inputs` 解析选包，`build` 组装受选内容与新库 | 同时复用路径、成员校验和翻译公开版检查 |
| [Verify-M4.py](scripts/Verify-M4.py) | 比对冻结 M4 归档、示例、哈希和工作区输入 | 依赖里程碑指针与历史输出，适用范围限 M4 |
| [package_sdk.py](scripts/package_sdk.py) | `publish` 组装独立 SDK 与便携包内开发材料 | 增删随包参考文档时核对 `REFERENCES` 清单。`verify_sdk_archive` 复核文件与 UI 证明 |

#### 批次管理与公开发行

| 文件 | 职责与关键实现 | 调用关系与修改注意 |
| --- | --- | --- |
| [cloud_release.py](scripts/cloud_release.py) | 触发或续接公开源码的云端构建，导入同一源码树的产物 | [交付模式与命令](README.md#github-actions-云端编译) |
| [cloud_build.py](scripts/cloud_build.py) | 在 Windows 托管运行器编译主程序、SDK 和选定插件 | 保留原始证明及任务、源码标识 |
| [cloud_materials.py](scripts/cloud_materials.py) | 从摘要固定的发行包还原许可材料和媒体文件 | 仅提取清单中的文件 |
| [Endorse-CloudBuild.ps1](scripts/Endorse-CloudBuild.ps1) | 复核来源、程序及原始签名后逐份加签 | 使用签署机独立安装的验证器和本机 CNG 密钥 |
| [release.py](scripts/release.py) | `run`、`build_batch`、`check_batch` 组织比较、准备、续传和回读 | 默认预览，按模式调用下列模块，版本变更需单独检查 |
| [release_inputs.py](scripts/release_inputs.py) | 比较插件版本、寻找已签名 ZIP、生成快照并选择开发包 | 已发布版本必须保持原摘要 |
| [release_local.py](scripts/release_local.py) | `local_build` 加载 MSVC，`hosts_for` 识别目标实例 | 区分主程序与助手，运行中的日常版替换后以 `--background` 恢复到托盘 |
| [release_build.py](scripts/release_build.py) | 准备可信工具、运行 Release 构建并核验 UI 证明 | `verify_artifact`、`check_receipt` 供分包和桌面复用 |
| [official-plugins.json](scripts/official-plugins.json) | 维护延后、按 Host 版本退役的 ID 及逐版说明 | 与工作区发现结果共同决定发行范围 |
| [official_plugins.py](scripts/official_plugins.py) | `discover` 选包，`assemble`、`verify_batch` 生成和复核签名批次 | 本地操作，签名索引交给发布脚本 |
| [publish_official.py](scripts/publish_official.py) | 获取、核对、发布插件批次及合并线上目录 | 更新前后比对索引、附件及退役项，写入需明确发布意图 |
| [host_notices.py](scripts/host_notices.py) | `stage_notices` 汇集受审依赖、工具链和许可材料 | Host 与官方插件打包共用，原件不可随缓存清理 |
| [host_catalog.py](scripts/host_catalog.py) | 生成、读取和验证主程序签名索引 | 核对五个发行附件，`host-v2.json` 仅登记主程序更新 ZIP |
| [package_windows.py](scripts/package_windows.py) | `package` 制作完整 ZIP、更新 ZIP 并汇总独立 SDK | 使用同一签名快照，在本地分包 |
| [publish_windows.py](scripts/publish_windows.py) | 校验 Windows 发行目录或执行稳定版发布 | `--check` 只做本地核对，发布前另查线上版本 |

<a id="doc-files"></a>

### 11.6　现行专题与本机工作记录

[按问题选择专题](docs/README.md)。日常开发看本节，追溯旧版再看下一节。需求 ID 的历史分期和当前行为分别维护。

| 文件 | 用途 |
| --- | --- |
| [docs/README.md](docs/README.md) | 现行文档总入口，说明每类规则在哪里维护 |
| [docs/01_产品与功能/产品与行为.md](docs/01_产品与功能/产品与行为.md) | 按当前行为追踪首次启用、入口、触发、执行、结果与诊断 |
| [docs/02_架构与工程契约/平台契约.md](docs/02_架构与工程契约/平台契约.md) | 从平台源码核对进程边界、清单、IPC、状态、存储事务和工具链 |
| [docs/03_界面与交互规范/共享组件与交互规范.md](docs/03_界面与交互规范/共享组件与交互规范.md) | 正式 UI 基线，定义组件、语义令牌、十层检查和实机核对要求 |
| [docs/03_界面与交互规范/窗口与输入.md](docs/03_界面与交互规范/窗口与输入.md) | 核对窗口承载、焦点、多屏手势、主题阅读与组件缺口 |
| [docs/04_插件开发规范/插件开发与分发.md](docs/04_插件开发规范/插件开发与分发.md) | 连接 SDK、能力协商、安装升级和官方分发 |
| [docs/05_安全与隐私/安全与数据.md](docs/05_安全与隐私/安全与数据.md) | 确认信任边界、敏感数据与恢复范围，核对许可材料 |
| [docs/06_测试与验收/验收指南.md](docs/06_测试与验收/验收指南.md) | 按改动类型选择验收步骤、预期和证据 |
| [docs/07_后续规划/演进与范围.md](docs/07_后续规划/演进与范围.md) | 区分历史分期、当前范围和仍待核验的事项 |
| [docs/07_后续规划/云同步技术设计.md](docs/07_后续规划/云同步技术设计.md) | 区分首批个人云同步能力、后续插件协议和分阶段验收条件 |
| [archive/README.md](archive/README.md) | 归档边界和新旧专题对应关系，复现指定版本时查阅 |

以下材料仅在完整工作区可用。文件名均相对仓库根目录。

| 本机文件 | 用途 |
| --- | --- |
| `AGENTS.md` | 统一维护本机协作约定、四个目录的专属规则与文档导航 |
| `docs/本机/维护手册.md` | 当前状态、待核对事项、桌面同步、插件投放与回执查询 |
| `docs/本机/决策记录.md` | 按编号保留决定依据，文首按主题给出当前适用范围 |
| `docs/07_后续规划/需求追踪/README.md` | 需求 ID、原始值、生效值与代码专题的对应规则 |
| `docs/07_后续规划/需求追踪/matrix_data.json` | 源工作表及逐项需求，生效视图包含现行专题路径和章节 |
| `docs/07_后续规划/需求追踪/MVP需求阶段映射.json` | 分期和切片，用稳定 ID 对应需求明细 |
| `docs/07_后续规划/需求追踪/源表补充记录.json` | 源表附表、历史口径和覆盖说明 |

<a id="archive-files"></a>

### 11.7　归档文件索引

以下内容仅供追溯。每组文件名相对组标题，链接对应纳入 Git 的归档材料。旧文档中的阶段、验收结论和代码行号按原记录理解。

[archive/MVP阶段资料](#history-0) · [archive/MVP阶段资料/08_实施规划与AI协作](#history-1) · [archive/MVP阶段资料/history](#history-2) · [archive/历史决策/02_产品架构](#history-3) · [archive/历史决策/05_平台能力与插件](#history-4) · [archive/历史决策/06_数据隐私与安全](#history-5) · [archive/历史决策/10_架构决策记录](#history-6) · [archive/历史决策/11_工程契约](#history-7) · [archive/历史验收](#history-8) · [archive/原始需求](#history-9) · [archive/原始需求/00_文档治理](#history-10) · [archive/原始需求/00_文档治理/原始输入_V2.7](#history-11) · [archive/原始需求/01_产品定义](#history-12) · [archive/原始需求/03_需求规格](#history-13) · [archive/原始需求/09_需求追踪](#history-14) · [archive/设计原型](#history-15) · [archive/设计原型/10_Pane竞品设计研究](#history-16) · [archive/设计原型/10_Pane竞品设计研究/assets](#history-17) · [archive/设计原型/11_LesPortal视觉重构研究](#history-18) · [archive/设计原型/11_LesPortal视觉重构研究/assets](#history-19)

<a id="history-0"></a>

#### archive/MVP阶段资料

| 文件 | 历史用途 |
| --- | --- |
| `专题导航快照.md` | 切换到现行文档体系前的快照，按专题定位契约、代码与里程碑 |
| `索引快照.md` | 切换到现行文档体系前的快照，本机阅读起点，引导至当前状态和专题图 |

<a id="history-1"></a>

#### archive/MVP阶段资料/08_实施规划与AI协作

| 文件 | 历史用途 |
| --- | --- |
| `01_最小调用闭环交接.md` | 追溯 Host 到独立示例第一次闭环的交接范围 |
| `02_MVP与迭代路线图.md` | 查里程碑顺序、目标和依赖 |

<a id="history-2"></a>

#### archive/MVP阶段资料/history

| 文件 | 历史用途 |
| --- | --- |
| `2026-11-19-工程准备.md` | 初始工程准备交接 |
| `2026-11-20-M0.md` | M0 进程调用阶段快照 |
| `2026-11-20-M1.md` | M1 主窗阶段快照 |
| `2026-11-21-M2后台验收后.md` | M2 后台验收后交接与分批记录 |
| `2026-11-21-M3发行与后台验证后.md` | M3 发行与后台验证后交接 |

<a id="history-3"></a>

#### archive/历史决策/02_产品架构

| 文件 | 历史用途 |
| --- | --- |
| [00_产品架构总纲.md](archive/历史决策/02_产品架构/00_产品架构总纲.md) | 从一次调用理解 Host、插件和系统边界 |
| [01_核心对象与状态模型.md](archive/历史决策/02_产品架构/01_核心对象与状态模型.md) | 区分插件、动作、任务与状态所有者 |
| [02_模块职责与协作契约.md](archive/历史决策/02_产品架构/02_模块职责与协作契约.md) | 按模块核对输入输出、故障责任和协议交接 |

<a id="history-4"></a>

#### archive/历史决策/05_平台能力与插件

| 文件 | 历史用途 |
| --- | --- |
| [01_插件契约与清单规范.md](archive/历史决策/05_平台能力与插件/01_插件契约与清单规范.md) | 核对插件清单声明、授权与发布要求 |
| [02_能力接口与提供者.md](archive/历史决策/05_平台能力与插件/02_能力接口与提供者.md) | 查能力发现、提供者与 Host 内置 AI 的分工 |
| [03_插件依赖与兼容契约.md](archive/历史决策/05_平台能力与插件/03_插件依赖与兼容契约.md) | 查依赖解析、兼容和不可用状态 |
| [04_开发者SDK与插件模板.md](archive/历史决策/05_平台能力与插件/04_开发者SDK与插件模板.md) | 从模板到首次调用，结合独立 SDK 指南阅读 |
| [05_插件打包发布与兼容.md](archive/历史决策/05_平台能力与插件/05_插件打包发布与兼容.md) | 核对官方批次与手动导入升级的差异 |
| `06_官方预装插件规格.md` | 保留 CR-001 首版预装范围，现行目录另查发行配置 |

<a id="history-5"></a>

#### archive/历史决策/06_数据隐私与安全

| 文件 | 历史用途 |
| --- | --- |
| [01_存储备份与迁移规范.md](archive/历史决策/06_数据隐私与安全/01_存储备份与迁移规范.md) | 核对数据所有者、备份边界和版本迁移 |
| [02_信任模型与执行风险.md](archive/历史决策/06_数据隐私与安全/02_信任模型与执行风险.md) | 界定安装来源、授权和外部进程风险 |
| [03_开源许可证与第三方依赖合规.md](archive/历史决策/06_数据隐私与安全/03_开源许可证与第三方依赖合规.md) | 查第三方声明与各包分发范围 |
| `04_M1构建依赖.md` | 追溯 M1 依赖审查，当前版本以锁文件为准 |

<a id="history-6"></a>

#### archive/历史决策/10_架构决策记录

| 文件 | 历史用途 |
| --- | --- |
| [ADR-ENG-001_插件进程与模块边界.md](archive/历史决策/10_架构决策记录/ADR-ENG-001_插件进程与模块边界.md) | 记录进程拆分、隔离取舍和回退路线 |
| [ADR-ENG-002_Manifest与IPC版本契约.md](archive/历史决策/10_架构决策记录/ADR-ENG-002_Manifest与IPC版本契约.md) | 记录版本协商、身份和命名管道方案 |
| [ADR-ENG-003_持久化与安全升级.md](archive/历史决策/10_架构决策记录/ADR-ENG-003_持久化与安全升级.md) | 追溯迁移、存储与升级恢复的实现理由 |
| [ADR-ENG-004_工具链锁定与Windows适配.md](archive/历史决策/10_架构决策记录/ADR-ENG-004_工具链锁定与Windows适配.md) | 记录 Windows 工具链选择及上游适配问题 |
| [ADR-ENG-005_状态机与工程参数治理.md](archive/历史决策/10_架构决策记录/ADR-ENG-005_状态机与工程参数治理.md) | 区分状态机要求、候选参数和冻结过程 |
| `ADR-TECH-001_技术路线对比_待批准.md` | 历史路线提案，已由 TECH-002 取代 |
| [ADR-TECH-002_GPUI_Rust主技术路线_已批准.md](archive/历史决策/10_架构决策记录/ADR-TECH-002_GPUI_Rust主技术路线_已批准.md) | Rust 与 GPUI 已批准路线和适用边界 |

<a id="history-7"></a>

#### archive/历史决策/11_工程契约

| 文件 | 历史用途 |
| --- | --- |
| [01_Manifest与版本兼容.md](archive/历史决策/11_工程契约/01_Manifest与版本兼容.md) | 清单身份、动作、参数与版本兼容，落地看 protocol |
| [02_IPC消息与错误契约.md](archive/历史决策/11_工程契约/02_IPC消息与错误契约.md) | 检查握手、分帧、错误和重复调用，区分候选与现行帧 |
| [03_动作状态与事件同步.md](archive/历史决策/11_工程契约/03_动作状态与事件同步.md) | 查执行状态、取消竞争与事件同步 |
| [04_存储与升级事务.md](archive/历史决策/11_工程契约/04_存储与升级事务.md) | 查数据库、文件操作和升级事务的恢复边界 |
| [05_Windows适配与工具链.md](archive/历史决策/11_工程契约/05_Windows适配与工具链.md) | 梳理系统适配、构建输入与验证职责 |
| [06_工程参数登记表.md](archive/历史决策/11_工程契约/06_工程参数登记表.md) | 核对候选阈值、性能参数和确认状态 |

<a id="history-8"></a>

#### archive/历史验收

| 文件 | 历史用途 |
| --- | --- |
| `01_质量策略与验收证据规范.md` | 规定验收责任、证据种类和结论范围 |
| `04_Rust_GPUI_Gate0实施验收清单.md` | 核对 Rust 与 GPUI 可行性门槛 |
| `05_V2.7_MVP场景验收.md` | 按场景追踪 MVP 端到端预期 |
| `06_分里程碑验收与需求覆盖.md` | 将需求 ID 映射至里程碑和验证职责 |
| `07_M0_PowerShell验证.md` | 复现 M0 独立示例调用验证 |
| `08_M1_Win10验证.md` | 追踪 M1 Windows 主窗口和交互检查 |
| `09_M2_卸载与重装_Win10.md` | 第一批卸载、保留、重装操作清单 |
| `10_M2_第一批_Win10执行记录.md` | 第一批执行证据，配合 09 查实际结论 |
| `11_M2_在途停用_Win10.md` | 第二批在途任务期间停用的现场步骤 |
| `12_M2_第二批_Win10执行记录.md` | 第二批停用与收尾证据 |
| `13_M2_强停卸载_Win10.md` | 第三批等待、强停和取消卸载操作 |
| `14_M2_第三批_Win10执行记录.md` | 第三批强停与恢复证据 |
| `15_M2_安全升级与回退_Win10.md` | 第四批升级、取消、回退和重启步骤 |
| `16_M2_第四批_Win10执行记录.md` | 第四批升级与回退证据 |
| `17_M2_完整开发交付与统一验收.md` | M2 串联安装、调用、维护与卸载的验收入口 |
| `18_M2_完整版本_Win10后台验证记录.md` | 区分 M2 已完成后台场景与待人工核对部分 |
| `19_M3_命令面板统一验收.md` | M3 面板现场验收与竞态、迁移用例 |
| `20_M3_Win10后台验证.md` | 对照 M3 面板后台验证和发行代次 |
| `21_M4_鼠标轮盘_Win10统一验收.md` | M4 轮盘操作、跨屏坐标与输入记录 |
| `22_M4_需求覆盖与后台验证.md` | 按 ID 追踪 M4 结果和 CR-002 定位修订 |
| `23_日常操作问题与修复.md` | 按轮次追溯日常问题、静态复查和修复 |
| `构建与交付记录.md` | 切换到现行文档体系前的快照，查本机命令、先决条件和历次交付回读 |
| `状态记录.md` | 切换到现行文档体系前的快照，核实当前里程碑、验证状态与未完成事项 |
| `风险原始记录.md` | 切换到现行文档体系前的快照，记录尚待排除的技术与实机风险 |

<a id="history-9"></a>

#### archive/原始需求

| 文件 | 历史用途 |
| --- | --- |
| `AI编码需求输入规则_V2.7.md` | 将需求、决策和验收条件整理成开发输入 |
| `MVP端到端验收清单_V2.7.md` | 原 MVP 验收入口与旧版用例的对应关系 |
| `MVP逐条需求切片_V2.7.csv` | 原始分期切片，追溯 JSON 覆盖前的阶段 |
| `后续版本补齐功能清单_V2.7.md` | 追溯推迟项和后续范围 |
| `需求最终收敛与一致性修订报告_V2.7.md` | 汇总 V2.7 裁决与修订背景，结合生效覆盖阅读 |
| `需求追踪矩阵_V2.7.xlsx` | 原始工作簿，用于回查需求 ID 与单元格 |

<a id="history-10"></a>

#### archive/原始需求/00_文档治理

| 文件 | 历史用途 |
| --- | --- |
| `01_文档导航与权威来源.md` | 追查产品规则、实施记录与验收证据各自的权威来源 |
| `02_文档变更与决策治理.md` | 区分事实、方案和验证结论，规定变更记录与冲突处理 |
| `03_重建来源与待明确事项.md` | 标识从残存材料重建的内容和仍待确认的问题 |
| `04_V2.7最终收敛裁决与优先级.md` | 处理 V2.7 旧结论与 CR-001、CR-002 的优先级 |

<a id="history-11"></a>

#### archive/原始需求/00_文档治理/原始输入_V2.7

| 文件 | 历史用途 |
| --- | --- |
| `AGENTS.历史.md` | 历史协作规则，不能替代当前根目录约定 |
| `AI编码需求输入规则_V2.7.md` | 重建前的开发输入格式与技术裁决要求 |
| `MVP端到端验收清单_V2.7.md` | 追溯原始用例与旧版验收数量 |
| `README.md` | 列出五份 Markdown 与两份数据原件的对应关系 |
| `后续版本补齐功能清单_V2.7.md` | 追溯延期能力原有分期 |
| `需求最终收敛与一致性修订报告_V2.7.md` | 保留最初裁决汇总和变更前口径 |

<a id="history-12"></a>

#### archive/原始需求/01_产品定义

| 文件 | 历史用途 |
| --- | --- |
| `01_产品定位与目标用户.md` | 界定目标用户、典型桌面任务和产品范围 |
| `02_首次启动与默认状态.md` | 查初次启动与空库预期，对照后续官方随附策略 |

<a id="history-13"></a>

#### archive/原始需求/03_需求规格

| 文件 | 历史用途 |
| --- | --- |
| `01_命令面板与搜索系统PRD.md` | 查候选来源、查询与执行路径，对照 palette |
| `02_动作与任务系统PRD.md` | 查动作参数、并发、取消和终态呈现 |
| `03_上下文与事件PRD.md` | 查上下文采集时点与事件传播边界 |
| `04_平台设置中心PRD.md` | 查平台偏好、配置入口和保存预期 |
| `05_插件生命周期PRD.md` | 区分启用、会话存活、退出与异常恢复 |
| `06_插件安装与管理PRD.md` | 查导入、版本检查、管理和卸载流程 |
| `07_工作空间与规则PRD.md` | 追溯场景和规则规划，先核对所在阶段 |
| `08_主程序运行与系统集成PRD.md` | 查单实例、托盘、启动退出和 Windows 集成 |
| `09_快捷键与触发器PRD.md` | 区分唤起操作、动作绑定与按键冲突 |
| `10_通知与诊断PRD.md` | 核对默认静默、异常提示和本地诊断 |
| `11_更新与分发PRD.md` | 界定更新触发、版本范围与分发责任 |

<a id="history-14"></a>

#### archive/原始需求/09_需求追踪

| 文件 | 历史用途 |
| --- | --- |
| `README.md` | 说明数据字段、覆盖和回溯规则 |

<a id="history-15"></a>

#### archive/设计原型

| 文件 | 历史用途 |
| --- | --- |
| `01_鼠标轮盘交互规范.md` | 核对起手屏定位、内移、扇区和取消手势 |
| `03_插件窗口与UI规范.md` | 核对插件窗口承载、关闭行为和交互边界 |
| `04_视觉设计与主题规范.md` | 查组件来源、主窗尺寸与暗色阅读要求，冲突按正式基线处理 |
| `05_国际化与可访问性规范.md` | 核对文本资源、键盘导航和可访问性 |
| `06_M1主窗口与入口草图.md` | 还原早期入口布局的设计意图 |
| [07_主界面交互原型.html](archive/设计原型/07_主界面交互原型.html) | 离线主题与交互原型，脚本从 Kit 资源同步配色 |
| `08_插件管理页改版评审.md` | 追踪管理页操作范围和重排理由 |
| `09_轮盘手势_独立编辑器.svg` | 轮盘独立编辑方案的评审插图 |
| `09_轮盘手势_生效总览.svg` | 应用覆盖和继承结果的总览插图 |
| `09_轮盘手势配置页改版评审.md` | 解释场景、清空和恢复继承，早期源码路径只供追溯 |

<a id="history-16"></a>

#### archive/设计原型/10_Pane竞品设计研究

| 文件 | 历史用途 |
| --- | --- |
| `UI审美验收清单.md` | 将设计对照整理为人工验收条目 |
| `index.html` | 汇集竞品研究、图像及评审要点 |

<a id="history-17"></a>

#### archive/设计原型/10_Pane竞品设计研究/assets

| 文件 | 历史用途 |
| --- | --- |
| `Pane-LICENSE.txt` | 记录竞品研究素材使用许可 |
| `feat-app-library-dark.jpg` | 报告对照图，应用库的暗色样例 |
| `feat-app-library-light.jpg` | 报告对照图，应用库的亮色样例 |
| `feat-clipboard-dark.jpg` | 报告对照图，剪贴板的暗色样例 |
| `feat-clipboard-light.jpg` | 报告对照图，剪贴板的亮色样例 |
| `feat-files-dark.jpg` | 报告对照图，文件的暗色样例 |
| `feat-files-light.jpg` | 报告对照图，文件的亮色样例 |
| `feat-launcher-dark.jpg` | 报告对照图，启动器的暗色样例 |
| `feat-launcher-light.jpg` | 报告对照图，启动器的亮色样例 |
| `feat-memo-dark.jpg` | 报告对照图，备忘的暗色样例 |
| `feat-memo-light.jpg` | 报告对照图，备忘的亮色样例 |
| `feat-ocr-dark.jpg` | 报告对照图，识别的暗色样例 |
| `feat-ocr-light.jpg` | 报告对照图，识别的亮色样例 |
| `feat-screenshot-dark.jpg` | 报告对照图，截图的暗色样例 |
| `feat-screenshot-light.jpg` | 报告对照图，截图的亮色样例 |
| `feat-super-dark.jpg` | 报告对照图，扩展功能的暗色样例 |
| `feat-super-light.jpg` | 报告对照图，扩展功能的亮色样例 |
| `hero-dark.jpg` | 报告对照图，总览的暗色样例 |
| `hero-light.jpg` | 报告对照图，总览的亮色样例 |
| `report.css` | 研究报告布局和配色 |
| `report.js` | 驱动研究页面的交互与主题对照 |
| `sources.txt` | 记录图片上游和许可来源 |

<a id="history-18"></a>

#### archive/设计原型/11_LesPortal视觉重构研究

| 文件 | 历史用途 |
| --- | --- |
| `index.html` | 主窗设计评审入口，使用本地模拟数据 |
| `原生组件映射.md` | 标出原型与原生组件的对应及差距 |
| `原生还原验收.md` | 记录从原型回到原生界面的核对步骤 |
| `研究说明.md` | 解释评审起点、操作方法与视觉取舍 |
| `轮盘.html` | 直达轮盘模拟页，复用原型脚本和资源 |

<a id="history-19"></a>

#### archive/设计原型/11_LesPortal视觉重构研究/assets

| 文件 | 历史用途 |
| --- | --- |
| `LICENSE-LUCIDE` | 本原型所用 Lucide 图标许可，独立于插件分发 |
| `audio.svg` | 音频工具示意图标 |
| `baseline.css` | 视觉研究共用基础样式 |
| `clip.svg` | 剪贴板工具示意图标 |
| `dusk.svg` | 测试材质与前景对比的背景图 |
| `glyphs.js` | 离线图标路径字典 |
| `mark.svg` | 原型品牌标记 |
| `model.js` | 准备模拟数据、导航与控件状态 |
| `native.css` | 模拟原生窗口和共享控件外观 |
| `overlay.js` | 按物理尺寸叠加用户提供的对照图 |
| `palette.css` | 命令浮窗布局与结果行样式 |
| `palette.js` | 模拟搜索、提交与键盘操作 |
| `pin.svg` | 置顶工具示意图标 |
| `review.js` | 组织评审任务并导出记录 |
| `script.svg` | 脚本工具示意图标 |
| `shot.svg` | 截图工具示意图标 |
| `studio.css` | 评审工作台布局和尺寸选项 |
| `studio.js` | 切换背景、画布、布局和模拟设置 |
| `text.svg` | 文字工具示意图标 |
| `translate.svg` | 翻译工具示意图标 |
| `views.js` | 组合动作库、选择器和设置页面 |
| `wheel.css` | 轮盘配置与扇区外观 |
| `wheel.js` | 模拟槽位选择、键盘编辑与方向提示 |

[返回开头](#guide) · [按需求查找](#tasks) · [维护说明](#maintain)
