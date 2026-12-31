# Manifest 与版本兼容契约

> **历史资料**　保留当时的范围、判断和验证状态。当前工作从[现行文档](../../../docs/README.md)进入。

> 日期：2026-11-18。文档重建已获用户授权。本轮只编写 Markdown，不生成源码、配置或可执行 Schema。
> 工程方向已确认；本文件具体字段、版本号、语法和默认值属于 ENG-Q07 候选，未批准、未实现、未验证。容量和时间统一引用 ENG-P 参数。

## 1. 范围和权威来源

关联 PLG-013/015、AR-004/005、API-001/003/004/016、DS-014/024/076/077/078/080/081/085。已确认语义包括稳定身份、版本与必需特性同时检查、三类依赖、双层参数校验、原子注册。以下物理格式与字段是可审阅工程候选。

只定义本地插件包或开发目录的清单，不提供插件商店、联网获取或自动执行下载内容。首版无预装业务插件，独立示例插件按相同安装、信任与校验流程导入。

## 2. 物理格式候选

清单文件候选名 manifest.json，UTF-8 JSON 单对象，版本 1.0。拒绝重复键、非法 UTF-8、非有限数及超过深度/容量的输入。包内路径必须相对包根，规范化后仍在根内；拒绝绝对路径、父目录穿越、设备路径、重解析点越界及解压目标冲突。实际签名、包散列、安装位置由 Host 计算，不能信任清单自称“已签名/安全”。

参数见[登记表](06_工程参数登记表.md)：ENG-P001/003/004/005/006。文本长度上限按 UTF-8 字节计；显示文案另有视觉约束。

## 3. 顶层字段

| 字段 | 类型 | 必选 | 语义与校验 |
|---|---|---|---|
| manifestVersion | major/minor 整数组合 | 是 | 清单格式版本，候选 1.0，与插件版本无关 |
| pluginId | 字符串 | 是 | 永久稳定身份；推荐小写反向域名风格；不从显示名生成 |
| name | 字符串 | 是 | 用户可辨名称，允许同名不同 ID；长度有界 |
| version | SemVer 字符串 | 是 | 包版本；同版本不同内容散列不静默覆盖 |
| publisher | 名称及可选链接对象 | 是 | 自述来源，不表示已验证发布者 |
| description | 字符串 | 否 | 纯文本说明，不作为代码执行或授权来源 |
| license | 字符串 | 是 | 包声明的许可证标识，合规状态另由审核记录维护 |
| entrypoint | 相对可执行文件路径 | 是 | Windows x64 可执行插件入口；必须在验证后的包内 |
| packageFiles | 文件对象数组 | 否 | 附加程序、运行库、模型和许可证等随包文件。每项声明包内路径 `path`、字节数 `size`、64 位十六进制 `sha256`。省略时沿用两文件包 |
| target | 平台/架构对象 | 是 | MVP 仅 windows/x86_64；不兼容平台拒绝启用 |
| hostApi | minInclusive/maxExclusive 对象 | 是 | 两个明确 SemVer 边界；初版建议 >=0.1.0 且 <0.2.0 |
| wireProtocol | major/minMinor/maxMinor 对象 | 是 | 指明可协商范围；候选 major 1、minor 0 |
| requiredFeatures | 字符串集合 | 是，可空 | 不支持则拒绝加载/发布，不按“版本差不多”跳过 |
| optionalFeatures | 字符串集合 | 是，可空 | 不支持只按声明降级，不改变无关动作 |
| roles | 枚举集合 | 是 | actions、capabilities、backgroundServices、windows，至少一项 |
| actions | 动作定义列表 | 角色需要时 | ID 唯一、全部契约合法才发布 |
| capabilities | 能力提供声明列表 | 角色需要时 | 标准能力 ID、版本、功能与绑定动作 |
| backgroundServices | 服务声明列表 | 角色需要时 | 服务 ID、默认生命周期、授权说明；安装不等于启动 |
| windows | 窗口声明列表 | 角色需要时 | 窗口 ID、标题资源键、单/多实例能力；MVP 不承诺复杂多窗管理 |
| dependencies | 三类依赖列表 | 是，可空 | Host API、标准能力、公开动作；必需/可选及受影响功能明确 |
| requestedPermissions | 权限/风险声明列表 | 是，可空 | 仅声明申请，不构成用户授权，也不是系统沙箱 |
| dataSchemaVersion | 非负整数 | 是 | 插件标准数据版本；不与平台数据库版本混用 |
| extensions | 命名空间对象 | 否 | 未知可选扩展可警告忽略；未知必需扩展必须列入 requiredFeatures 并拒绝 |

未知顶层核心字段候选策略是报错，提示是否应放入 extensions；扩展内容不能覆盖 pluginId、entrypoint、权限或版本含义。清单中角色与相应列表矛盾时拒绝，不猜插件意图。

### 可选的插件展示资料

`extensions["lesportal.metadata"]` 可声明两个独立的字符串字段。

| 字段 | 含义 |
| --- | --- |
| `author` | 作者署名。缺省时界面按「发布者」展示既有的 `publisher.name`。 |
| `publishedAt` | 由插件开发者声明的当前版本发布时间，采用带时区的 RFC 3339 时间戳，如 `2026-12-09T10:00:00+08:00`。 |

Host 逐项读取有效资料，忽略缺省、类型有误、空白或超过 4096 字节的展示值，并省略无法解析的发布时间。未识别的扩展键随原清单保留。资料只用于展示，安装信任继续使用现有发布者与来源校验。插件可直接声明这个扩展，无需增加权限或协商会话特性。[SDK 清单示例](../../../sdk/README.md#声明插件作者与版本发布时间)

### 公开动作默认图标

清单顶层的 `extensions["lesportal.actionIcons"]` 是可选对象，键为本插件的公开 `actionId`，值为内置图标的稳定名称，如 `square-terminal`。仅声明默认图标无需增加权限、协商特性或改变动作契约版本。多公开动作插件应逐个填写。SDK 在 `check` 与 `package` 时提示遗漏，拒绝格式错误、非公开动作、未知动作和未知图标。Host 遇到不识别的值时沿用原有显示规则，保留用户选择。[开发示例](../../../sdk/skills/lesportal-plugin-dev/references/actions.md#动作图标) · [SDK 校验](../../../crates/sdk/src/icons.rs)

## 4. 身份与版本语义

pluginId 候选字符为小写 ASCII 字母、数字、点、短横线，下级局部 ID 使用同类可读字符。最大长度见 ENG-P005。ID 不是文件系统路径，应映射为经过安全编码/散列的目录名，不能直接拼接不受信任字符串。

相同 ID 的不同发布者或内容来源不能继承原信任。更新时比较已记录来源、验证状态与包散列，身份变化需再次说明并确认。无有效签名标为“未验证”，不能宣称恶意或安全。

版本范围不接受任意脚本表达式。候选是明确最小包含、最大不包含的边界，先校验范围自身有效，再检查实际 Host API 和必需功能。预发行版本候选规则是默认不匹配稳定范围，只有显式允许的精确预发行版本才可采用；最终语法属于 ENG-Q07。

wire major 不匹配拒绝。minor 在双方声明的闭区间交集中选最高公共值，并单独取双方支持且被本连接允许的特性集合。没有交集拒绝，不能靠忽略未知必需字段继续。

## 5. 动作定义字段

| 字段 | 类型 | 必选 | 约束 |
|---|---|---|---|
| actionId | 局部稳定 ID | 是 | 完整身份为 pluginId/actionId，不用名称匹配迁移 |
| contractVersion | SemVer | 是 | 输入输出契约版本；MVP 破坏变更须拒绝不兼容引用 |
| titleKey/descriptionKey | 文案资源键 | 是/否 | 首版中文资源化，业务文案不写入协议控制字段 |
| visibility | public/private | 是 | private 不供其他插件直接调用 |
| supportedEntrypoints | 字符串数组 | 否 | 动作支持的用户入口，可选 `palette`、`wheel`、`shortcut`。省略时支持全部三项，空数组表示均不支持。各项须唯一 |
| input/output | 参数/结果结构 | 是 | 对应下一节的受限类型表达；不含执行脚本 |
| parameterPolicies | 参数路径到策略映射 | 否 | fillFromContext/fixed/requireInteraction；不能自定义全局合并语义 |
| defaults | 与输入结构匹配的对象 | 否 | 仅有效默认值；敏感默认值不自动记录日志 |
| risk | readOnly/write/destructive/privileged | 是 | 候选分类；Host 可提高提示，不能因自称 readOnly 免除现有策略 |
| concurrency | 默认策略和允许范围 | 是 | parallel/queue/rejectDuplicate/safeReplace；不可并行约束不可被用户覆盖 |
| cancellation | unsupported/cooperative | 是 | cooperative 不代表一定能立即取消 |
| retrySafety | notDeclared/idempotent | 是 | 仅保留声明，MVP 不因此自动重试；默认 notDeclared |
| expectedResultChannels | 通道集合 | 否 | 只表达能力，实际投递仍取用户已授权策略 |
| requiredDependencies | 依赖 ID 集合 | 否 | 可选依赖失效时仅相关动作不可用，整批状态一致发布 |

fixed 参数是不可由调用者覆盖的约束。用户显式输入与其冲突时，候选做法是报错并说明，不静默把用户输入替换成固定值。默认值、配置、触发器和上下文的精确顺序见[参数快照](03_动作状态与事件同步.md)，仍待确认。

## 6. 参数与结果结构候选

| 属性 | 允许范围 | 语义 |
|---|---|---|
| type | string、boolean、integer、number、object、array | MVP 受限类型集合，不宣称实现完整 JSON Schema |
| required | 布尔值 | 缺失与空值不同；对象内按字段声明 |
| nullable | 布尔值 | 默认 false；null 不能作为“未提供”的隐式替代 |
| enum | 同类型有限集合 | 可选值列表必须与类型一致 |
| minimum/maximum | 有限数 | 适用数值，边界是否含端点固定为包含 |
| minLength/maxLength | 非负整数 | 文本长度口径需使用统一字符计数，另受传输字节上限限制 |
| properties/items | 子结构 | 对象/数组递归，受深度上限约束 |
| additionalProperties | reject/allow | 默认 reject；允许时仍受类型与总容量约束 |
| sensitive | 布尔值 | 标记脱敏、历史和诊断处理，默认禁止把敏感值写普通日志 |
| format | text/path/resourceRef 等已知提示 | 只辅助校验/表单，不授予文件系统权限 |
| default | 匹配类型的值 | 不可绕过 required 与 fixed 等策略 |

输入和输出都由 Host 检查结构，插件仍负责业务规则。类型正确但业务范围非法返回命名空间业务错误；输出结构不符返回契约错误，不能混为投递失败。大结果建议返回受控 resourceRef，不能用任意路径诱导 Host 读取系统文件。

## 7. 依赖、能力与窗口

依赖字段候选：dependencyId、kind、targetId、versionRange、required、affectedActionIds、requiredFeatures。kind 为 hostApi/capability/publicAction；publicAction 指向具体 pluginId/actionId，能力依赖优先标准能力身份，避免硬绑实现。

能力状态查询返回 supported、available、reasonCode、compatibleVersion、providerRef。MVP 用轻量本地示例验证，不内置 OCR。窗口声明不允许向 Host 面板注入 UI，窗口初始化失败由 Host 外部通知或任务记录承接。

Host 内置 `ai.chat` 文本服务。插件在权限、会话特性和能力依赖中声明 `ai.chat`，需要流式输出时另协商 `ai.chat.stream` 并在能力依赖的 `requiredFeatures` 加入 `stream`。用户在「平台设置 → AI 服务」指定默认连接，Host 不会自动切换联网或收费服务。[AI 消息契约](02_IPC消息与错误契约.md#平台-ai-服务)

## 8. 校验与发布顺序

包结构/路径→JSON 与容量→身份/版本→入口/平台→必需功能与依赖→全部动作输入输出→权限确认→启动握手→完整注册快照发布。每阶段失败返回字段路径及稳定错误码，不留部分动作。纯安装可以结束在未启用状态；启用后才按策略启动服务。

校验成功只表示契约可接受，不表示插件安全或业务已验证。正式包生成前也须通过最低契约校验，但本轮不创建打包器。

## 9. 待确认与用户验证

ENG-Q07 覆盖字段、类型、默认值、版本语法、参数策略、ID 命名。用户后续验证缺字段、重复 ID、未知扩展、必需特性缺失、最后一个动作非法、输入/输出类型错误及来源变更。预期拒绝明确、无半注册、无越权、无敏感日志。相关验收仍未执行。

## 10. M3 本地动作声明

`contextInputs` 是可选映射。键 `app` 和 `selection` 分别表示打开入口前的应用名和单段文本选区，值为当前动作输入对象的文本字段名。插件须在 `requestedPermissions` 中声明相应的 `context.app` 或 `context.selection`，供用户在导入和启用时核对。示例的 `print-selection` 可用于核对实际收到的值。

`feedback` 可省略，或声明 `task`、`window`。用户可按插件覆盖建议或单独授权自动复制文本。Windows 通知默认关闭，只有用户为该插件开启系统通知后，Host 才可发送。标准输出中的 `text` 用于文本呈现，`file` 可指向本地文件。用户点击文件按钮时由资源管理器定位文件。正文和错误代码可在任务中心核对。旧包省略这些字段时继续按原契约握手。[正式示例](../../../examples/process-plugin/package/manifest.json) · [清单验证](../../../crates/protocol/src/manifest.rs)
