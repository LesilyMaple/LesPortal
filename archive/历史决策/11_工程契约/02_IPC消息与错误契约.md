# IPC 消息与错误契约

> **历史资料**　保留当时的范围、判断和验证状态。当前工作从[现行文档](../../../docs/README.md)进入。

> 日期：2026-11-18。文档重建已获用户授权。本轮只编写 Markdown，不生成源码、配置或可执行 Schema。
> 工程方向已确认；本文件具体字段、版本号、语法和默认值属于 ENG-Q07 候选，未批准、未实现、未验证。容量和时间统一引用 ENG-P 参数。

## 1. 基线和边界

Named Pipe＋长度前缀 JSON 已获用户选择；4 字节头、小端、消息名称与版本初值为候选。关联 DS-014～019、DS-021、DS-076～081。协议承载平台管理的调用，不承诺拦截插件直接系统行为。

Host 作为服务端创建每运行实例通道，插件作为已启动客户端。正式版本和未来开发版本的运行身份不可混用。MVP 不通过网络端口提供此 IPC，不提供远端插件执行。

## 2. 分帧候选

| 项 | 候选规则 |
|---|---|
| 头部 | 4 字节无符号小端整数，仅表示后续负载字节数 |
| 负载 | 无 BOM UTF-8 JSON 单对象，不允许额外尾随 JSON 值 |
| 长度 | 1 至 ENG-P002 的上限；0、溢出或超上限拒绝 |
| 分片 | 读取不足时继续收集，不按单次读取视为整帧；写入需处理部分完成 |
| 解析 | 拒绝重复键、非法 UTF-8、深度超限、非有限数；分配前先检查长度 |
| 错误处置 | 无法可靠定位帧边界则关闭连接，标协议错误；不把连接关闭当任务已取消 |
| 背压 | 发送/接收队列有界；丢弃不得涉及未确认的执行或终态消息 |
| 大载荷 | 使用经授权、有期限的 resourceRef；不得允许任意路径越界读取 |

管道采用字节模式候选；采用消息模式也不能依赖一次读取完整消息。异步 I/O 不阻塞 UI 线程。容量统一见[参数登记](06_工程参数登记表.md)，日志不能混入协议通道。

## 3. 连接身份与握手

候选流程：Host 创建每次启动专用的随机端点并设置显式 DACL、拒绝远端→启动已核验的插件程序并保留进程句柄与创建时间→客户端连接→核对实际进程身份→双方 hello→版本/特性协商→绑定 runtimeId/generation→允许注册与调用。

- 端点名、PID 或插件自报 pluginId 均不能单独构成认证；与实际启动记录比对。
- 一次性启动凭据如采用，只能通过专用继承句柄等受控通道传递，不能放普通日志、命令行或长期配置；具体机制属于 ENG-Q08。
- 同用户恶意原生进程仍可能拥有较强访问能力，本方案不声称是完整安全沙箱。
- 高权限辅助使用单独通道和窄操作白名单，不允许把任意插件方法透传为管理员操作。
- 握手前只接受有界的 hello/拒绝消息。升级或重启生成新运行代，不能复用旧凭据。
- 一旦拒绝，返回不含敏感值的原因并关闭连接；不得不断无限重试。

## 4. 信封字段

| 字段 | 类型 | 适用/约束 |
|---|---|---|
| protocolMajor/protocolMinor | 非负整数 | 所有消息；应等于协商结果 |
| kind | request/response/event | 所有消息 |
| messageId | 不透明唯一字符串 | 本发送实例内唯一，不能视为业务幂等键 |
| requestId | 不透明字符串 | request/response 必填，用于响应关联 |
| method | 已知方法名 | request 必填，未知必需方法明确拒绝 |
| sessionId | 不透明字符串 | 握手完成后必填，Host 创建 |
| runtimeId/generation | 运行身份/非负整数 | 插件相关消息，必须匹配当前连接 |
| pluginId | 稳定 ID | 身份提示，仍须与连接记录校验 |
| executionId | 不透明 ID | 执行相关；由 Host 分配 |
| rootExecutionId/parentExecutionId | ID/可空 | 跨插件链追踪；不能自行获取上游全部上下文 |
| stateVersion | 单调非负整数 | 对象状态响应/事件，由权威服务产生 |
| eventSequence | 单调非负整数 | event；在会话内递增，不替代对象版本 |
| payload | 对象 | 按方法校验，不能放任意执行代码 |
| error | 错误对象 | response 失败时；不能与成功 payload 同时宣称成功 |

时间戳只用于显示和诊断，不能按墙钟比较决定终态；超时使用单调计时。未知可选扩展只能在约定扩展位置，不影响强约束。

## 5. 请求与事件候选

| 方法/事件 | 方向 | 必要内容 | 返回语义 |
|---|---|---|---|
| session.hello | 双向 | 协议范围、API 版本、特性、身份 | 建立兼容会话，不执行插件动作 |
| registry.prepare | 插件→Host | Manifest 散列、完整动作/能力快照 | 校验暂存，不公开半批动作 |
| registry.commit | 插件主管→注册服务 | 已校验快照标识、预期版本 | 原子替换；失败旧快照按生命周期保留/不可用 |
| action.invoke | Host→插件 | executionId、冻结参数、授权上下文最小集 | 接受/拒绝；接受不等于业务成功 |
| action.cancel | Host→插件 | executionId、请求原因 | 收到请求；实际取消需后续结果证据 |
| action.result | 插件→Host | executionId、结果/业务错误、运行代 | Host 校验后提交终态 |
| action.progress | 插件→Host | executionId、已知进度或未知进度 | 只更新进度，不生成虚假百分比 |
| execution.get | UI/主管→Host 服务 | executionId、已知版本 | 权威执行状态及版本 |
| registry.get | UI/主管→Host 服务 | 已知快照版本 | 完整或可安全应用的变更 |
| capability.query | 插件→Host | 能力 ID、版本/特性要求 | 结构化可用性及原因 |
| publicAction.invoke | 插件→Host | 目标动作、参数、父执行 ID | Host 重新校验授权并建立子执行 |
| window.open | Host→插件 | windowId、关联执行 ID | 窗口建立结果，失败统一反馈 |
| runtime.stop | Host→插件 | 已确认停机原因与策略 | 协调退出，不自动强杀 |
| runtime.heartbeat | 插件→Host | 健康摘要、运行代 | 活性信息，不证明业务已完成 |
| state.changed | Host→UI/订阅方 | 对象 ID、版本、事件序号 | 通知重新读取或应用版本化状态 |

registry.commit 是 Host 内受控管理操作，普通插件不能自行把未经校验的数据发布给 UI。表中 Host 内调用可用同一逻辑数据模型，不要求所有 Host 模块都跨进程。

### 平台 AI 服务

插件通过 `ai.chat.start` 提交请求 ID、父执行 ID、消息和流式选项。Host 校验插件权限、会话特性和能力依赖。没有父执行 ID 的后台请求还需该插件的后台 AI 授权，默认关闭。

Host 使用用户设置的默认连接发起 HTTPS 请求。密钥只在 Host 内解密和使用，插件不能通过 IPC 领取连接凭据。同一请求内的文本片段通过 `ai.chat.delta` 依次返回，最终结果或错误通过 `ai.chat.result` 返回。插件可用同一请求 ID 发送 `ai.chat.cancel`，取消后服务商可能已处理部分请求。[Host 实现](../../../crates/host/src/library/runtime/ai.rs) · [SDK 用法](../../../sdk/skills/lesportal-plugin-dev/references/capabilities.md#使用平台-ai-服务)

### 脚本动作图标同步

`scriptActions.icons.v1` 只供脚本动作插件与 Host 协商。通用插件通过[清单扩展](01_Manifest与版本兼容.md#公开动作默认图标)提供图标。脚本插件在同步目录前，通过 `scriptActions.icons.data` 分片发送变更，按同一请求 ID 与目录一起提交。Host 在命名配置事务内比对原值，遇到已应用的相同内容允许重试，原值冲突则回滚并返回 `SCRIPT_ICON_CONFLICT`。

Host 通过同一数据消息回送图标快照，插件每接收一片回复 `scriptActions.icons.next`。会话内跳过相同快照，传输中的多次变更只保留最新一份。Host 等待最新快照收妥后再确认同步，插件收到成功回执才清除本地待同步记录。[Host 会话](../../../crates/host/src/session/script_icons.rs) · [配置事务](../../../crates/host/src/catalog/icons.rs) · [插件重试](../../../plugins/script-actions/src/store/icons.rs)

脚本动作 1.6.0 起还要求 `scriptActions.iconStyle.v1`。协商后图标变更可携带独立的前景色与背景色，快照另含父动作外观。目录条目的可选 `sourceIcon` 只提供脚本类型显示提示，限定为 `square-terminal`、`file-terminal`、`app-window` 或 `keyboard`。插件不能通过图标变更写入此字段。外观不参与执行参数和执行版本计算。Host 与 1.5.0 同步时省略新增快照字段，并保留本地配色。

含手动配色的 `.lescripts` 使用 v4。只导出条目自身的设置，继承值在目标机重新解析。内置图标携带稳定 ID 与回退 PNG，自定义图片携带 PNG 本体。无配色的包按内容沿用 v1 至 v3。

## 6. 请求、去重和未知结果

Host 在发送执行请求前持久化 executionId 与调度记录。重复 requestId 在同会话内返回原请求处理记录，不再次创建执行；去重缓存容量/期限见 ENG-P013/014。若缓存已过期，不可把旧 executionId 当新执行，查询持久状态或返回可诊断错误。

IPC 断开、ACK 超时只表示通信阶段失败。若动作可能已执行，标记待同步/结果未知，不能自动重新发送成新动作。MVP 不承诺网络意义的 exactly-once，也不实现自动恢复有副作用任务。插件回报的终态须绑定执行和运行代；Host 持久化失败不能向 UI 宣告可靠完成记录已经保存。

## 7. 错误对象候选

| 字段 | 类型 | 含义 |
|---|---|---|
| namespace | platform 或 plugin:pluginId | 区分平台与业务 |
| code | 稳定字符串 | 供逻辑判断，不能只解析中文消息 |
| category | contract/dependency/permission/lifecycle/transport/storage/business | 稳定大类 |
| messageKey | 资源键 | 友好中文消息 |
| safeArgs | 已脱敏对象 | 不含输入正文、密钥、凭据 |
| fieldPath | JSON Pointer 风格字符串/空 | 指明字段，不回显敏感值 |
| executionId/traceId | ID/空 | 关联诊断 |
| retryDisposition | none/queryState/retryDelivery/manualOnly | 不授权自动重复业务 |
| detailsRef | 本地诊断引用/空 | 访问受控，不能包含任意外部 URL 执行指令 |

## 8. 平台错误码候选

| code | 类别 | 行为 |
|---|---|---|
| MANIFEST_INVALID / UNSUPPORTED_REQUIRED_FEATURE | contract | 不发布，指出字段或必需特性 |
| VERSION_INCOMPATIBLE / PROTOCOL_INVALID | contract/transport | 不握手或断开，保留诊断 |
| INPUT_INVALID / OUTPUT_INVALID | contract | 前者不执行业务；后者记录异常结果契约，不能当投递失败 |
| DEPENDENCY_UNAVAILABLE | dependency | 受影响动作不可用，不自动联网补齐 |
| PERMISSION_REQUIRED / PERMISSION_DENIED | permission | 按授权流程处理，不静默提权 |
| ACTION_UNAVAILABLE / CONCURRENCY_REJECTED / QUEUE_FULL | lifecycle | 不产生错误副作用，返回明确原因 |
| REQUEST_TIMEOUT / RUNTIME_UNRESPONSIVE | transport | 查询状态，不假定任务终止 |
| RUNTIME_CRASHED / EXECUTION_OUTCOME_UNKNOWN | lifecycle | 区分已知中断与未知结果，不自动重做 |
| CANCEL_UNSUPPORTED / FORCE_STOP_FAILED | lifecycle | 如实呈现任务仍可能运行 |
| STORAGE_UNAVAILABLE / PERSISTENCE_FAILED | storage | 不假报已可靠保存 |
| UPDATE_BLOCKED / ROLLBACK_FAILED | lifecycle/storage | 保持旧版或不可用状态，恢复失败需人工处理 |
| DELIVERY_FAILED / RESULT_UNAVAILABLE | lifecycle | 保留业务终态，只处理投递或结果引用 |
| INTERNAL_ERROR | lifecycle | 友好提示＋关联日志，无敏感堆栈直接外显 |

插件业务 code 必须位于自身 namespace，不得冒用 platform。插件所报错误属于输入数据，需要校验和脱敏。

## 9. 验证范围

用户后续检查分片、长帧、非法 JSON、重连、丢/重/乱序事件、重复请求、ACK 丢失、旧运行代消息、错误返回值与高权限通道。预期无重复业务执行、无终态倒退、无半注册、无敏感泄漏。全部未执行；数值与协议细节待 ENG-Q06/Q07/Q08 确认。
