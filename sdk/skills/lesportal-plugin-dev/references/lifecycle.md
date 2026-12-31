# 插件进程、后台运行与升级

插件由 Host 或 SDK 模拟器启动。不要双击入口 EXE 来验证动作。进程启动可能只是注册、健康检查或等待切换。将业务操作放在收到的动作或已获准的后台回调里，启动时不要主动开窗、发通知、发起网络请求或改写用户文件。

## 选择会话实现

`minimal`、`action`、`background` 和 `ai` 使用生成工程里的 `sdk/runtime`。保留 `serve(include_bytes!("../package/manifest.json"), ...)`，让运行时负责握手、注册、输入输出校验、重复执行检查和终态应答。短同步任务只需实现 [`Plugin::invoke`](actions.md)。

需要在窗口打开期间继续处理消息，或实现标准数据迁移时，可参考 `window` 生成工程的 `plugin/src/session.rs`。它直接使用随工程提供的 `lesportal_protocol`。自己维护会话需要遵守以下顺序。

1. 使用 Host 提供的管道名和进程 ID 连接。用 `Frame::validate_session` 核对每帧的插件 ID、运行实例和运行代，沿用 `read_frame`、`write_frame`。单帧 JSON 含协议字段最多 1 MiB。
2. 接收 `session.hello`，检查 Host API 和必需特性。以 `registry.prepare` 回送包版本、与清单一致的完整动作列表和协商后的特性。缺少必需特性或注册不一致时停止，不发布部分动作。
3. 收到 `action.invoke` 后核对动作与参数。能接手时及时回复 `action.accepted`，按同一个 `executionId` 跟踪工作，只提交一次终态。成功用 `action.result`，失败用 [`action.error`](security.md)。前台交接的 `windows.foreground.invoke` 另按[窗口规范](ui.md)处理。
4. 已声明协作取消的动作收到 `action.cancel` 后停止可取消的工作，清理本次资源，实际取消完成后回复 `action.cancelled`。已完成的操作如实报告，忽略重复请求或迟到的回调，避免再次产生副作用。
5. 协商了 `runtime.control` 时，用相同序号的 `runtime.pong` 回应 `runtime.ping`。收到 `runtime.stop` 或管道断开时停止接单，关闭窗口、释放后台资源并退出。不要把旧会话的执行 ID 或句柄带入新会话。

## 后台运行

只需用户主动触发的插件可沿用 `minimal`。若需要后台服务，在 `roles` 中加 `backgroundServices`，在 `requiredFeatures` 加 `runtime.control`，并声明 `runtime`。推荐从 `background` 模板的 `{"mode":"resident"}` 开始。

| 配置 | 运行规则 |
| --- | --- |
| 省略 `runtime` | Host 可在启用时启动进程以注册动作。进程存在不代表可以执行后台工作 |
| `runtime.mode: "onDemand"` | 仅需要按需动作时可省略后台角色。声明 `runtime` 就需要 `runtime.control` |
| `resident` 或 `scheduled` | 必须有后台角色。仅 `scheduled` 必填且允许 `intervalSeconds`，范围为 1 至 31536000。实际周期工作由插件实现，不能只靠这个字段触发 |

声明了后台角色和运行策略的插件默认随启用运行，用户可以关闭或暂停。运行时收到 `background.set` 后调用 `Plugin::set_background(enabled)` 并回复 `background.state`。自己维护会话时也要完成这一步。初始状态按关闭处理，直到 Host 明确开启。关闭时停止后台采集和定时任务，保留仍可使用的前台动作。[后台 AI 授权](security.md)单独控制。

在同步模板中，可实现 `background_interval` 返回 `Some(Duration)`。运行时在后台开启且管道空闲时按间隔调用 `background_tick`，间隔最短 50 毫秒。两者和动作共用会话线程，避免长时间阻塞。模拟器默认不授予后台运行。

## 选择数据目录

通过 `std::env::var_os` 读取路径，使用 `PathBuf` 组合文件名。所需路径缺失时给出可定位的错误，避免回退到当前工作目录、程序目录或固定的用户路径。

| Host 注入的变量 | 写入内容 |
| --- | --- |
| `LESPORTAL_PLUGIN_DATA_DIR` | 插件标准数据。Host 升级时复制到候选版本的独立目录 |
| `LESPORTAL_PLUGIN_CACHE_DIR`、`LESPORTAL_PLUGIN_TEMP_DIR` | 可重建的缓存与临时文件，不在其中保存唯一副本 |
| `LESPORTAL_PLUGIN_HISTORY_DIR` | 仅声明必需特性 `storage.privateHistory` 的插件按需使用。跨版本共享，独立于标准数据快照，探测时不提供 |

不要直接访问 Host 的数据库或其他插件的数据目录。使用独立历史目录时，插件负责兼容旧格式、保护未知格式及清理派生文件。回退标准数据不会撤销共享历史或外部文件的改动。

## 升级与迁移

用户首次导入可信包后，校验通过即安装并启用。同一 `pluginId` 的更高版本通过校验后自动升级，保留原来的启停及后台选择。更新目录只处理已安装插件。Host 协调在途动作、复制标准数据、检查候选程序，再提交切换或尝试回退。停用状态下也可能短暂启动候选程序。

**格式兼容时**保留 `dataSchemaVersion`，递增插件 `version` 即可。**确需改变数据格式时**提高 `dataSchemaVersion`，用 `dataMigrationsFrom` 逐一列出支持迁入的旧版本号，值必须唯一且低于目标。把 `upgrade.prepare` 加入必需特性，并实现以下协议。同步模板的 `serve` 没有通用迁移回调，单改清单会导致升级失败。

| `LESPORTAL_START_MODE` | 插件职责 |
| --- | --- |
| `normal` | 正常注册，等候动作和后台控制 |
| `upgrade-check` | 只处理候选副本，不依赖密钥。协商了 `upgrade.prepare` 时，核对 `fromSchema`、`toSchema`，同版本可直接确认。成功回 `upgrade.prepared` 和目标 `dataSchemaVersion`，失败回 `upgrade.rejected` 和稳定错误码。探测结束后响应停止 |
| `upgrade-standby` | 等待正式切换。协商了 `upgrade.prepare` 时等 `upgrade.activate` 或停止。未协商时等正常业务消息。激活前不修改共享历史或外部资源 |

发布前请用隔离的样本数据分别核对升级成功、旧格式不受支持和迁移失败。成功后原数据可读、开关保持原值。失败时检查旧版本和原数据能否恢复，并记录实际结果。普通动作模拟无法覆盖 Host 的升级事务。
