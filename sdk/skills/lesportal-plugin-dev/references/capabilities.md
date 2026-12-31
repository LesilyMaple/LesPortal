# 接入平台能力

先从 [Manifest](manifest.md) 确定要协商的特性、申请的权限及依赖的提供者。把只服务于个别动作的依赖限定在对应动作上。只有握手双方都支持的特性才能使用。成功导入后，提供者、连接及用户授权仍然可能变化。

| 需要 | 首选实现 |
| --- | --- |
| 查询提供者、使用平台 AI、发送固定组合键、切换置顶 | 无窗口模板中 `Plugin::invoke` 收到的 `ActionContext`。定义见生成工程的 `sdk/runtime/src/lib.rs` 和 `ai.rs` |
| 接收命令面板正文、选区 | 直接声明[动作输入](actions.md)，由 Host 在用户提交时填入 |
| 跨插件调用、窗口交接、回贴、交互截图 | 在插件 IPC 线程使用生成工程的 `crates/protocol/src/lib.rs` 中的 `Message` 类型，复用现有帧身份、执行 ID 和会话。下文标为消息的接口需要自己处理收发及取消 |

Host 对官方翻译的来源设置、脚本动作目录和编辑器有专用处理。第三方插件使用自己的 ID、通用设置、公开能力和[独立窗口](ui.md)，不要复制官方插件身份或专用特性。

## 提供者与跨插件调用

用 `new background` 和 `new action` 可分别生成计时服务和查询示例。提供者在 `roles` 中包含 `capabilities`，并声明 `capabilities` 数组。示例把 `sdk.timer` 的 `1.0.0` 版本、`elapsed` 特性绑定到公开动作 `status`。

查询方将 `capability.query` 加入 `requiredFeatures` 和 `requestedPermissions`，并在 `dependencies` 中声明所查的能力。下例只把提供者缺失的影响限定到 `require-timer`。

```json
{
  "dependencyId": "timer-provider",
  "kind": "capability",
  "targetId": "sdk.timer",
  "versionRange": {"minInclusive": "1.0.0", "maxExclusive": "2.0.0"},
  "required": true,
  "affectedActionIds": ["require-timer"],
  "requiredFeatures": ["elapsed"]
}
```

在动作里调用 `cx.providers("sdk.timer")?`，得到一组 `(插件 ID, 能力版本, 动作 ID)`。未声明权限、特性或目标会得到 `CAPABILITY_NOT_DECLARED`。没有匹配提供者时，普通查询可返回空列表，`require-timer` 在 Host 中不可用，`echo` 不受影响。关闭计时插件的后台运行会停止计时，停用整个插件才会移除该提供者。

要实际调用其他插件，另行声明 `publicAction.invoke` 特性与权限，并声明能匹配目标的能力依赖或 `kind: "publicAction"` 依赖。后者的 `targetId` 格式为 `插件ID/动作ID`，版本范围匹配动作契约。仅可调用可用、公开、`readOnly` 的目标。在已接受且仍在运行的父执行中发送 `Message::PublicInvoke`，带上独立的 `request_id`、父执行 ID、目标插件、动作和输入。匹配 `PublicResult` 后处理输出或错误，保留子执行 ID 供诊断。平台 AI 使用下面的专用接口。

## 使用平台 AI 服务

使用 `lesportal-sdk new ai org.example.writer <新目录>` 生成完整示例。新版 Host 内置 `ai.chat`，插件通过下方接口直接调用，无需查询提供者或读取连接密钥。用户在「平台设置 → AI 服务」开启服务并配置默认连接、模型和凭据。正文将发送给用户配置的服务，可能计费。向用户说明发送内容，避免将密钥、原文或回复写入诊断。

- 将 `ai.chat` 加入权限与会话特性。依赖 `kind: "capability"`、`targetId: "ai.chat"`，版本范围为 `[1.0.0, 2.0.0)`，`affectedActionIds` 包含使用 AI 的动作。流式调用还需协商 `ai.chat.stream`，并在能力依赖的 `requiredFeatures` 中包含 `stream`。
- 一次传入 1 至 128 条消息，角色可用 `system`、`user`、`assistant`，内容非空且 UTF-8 合计最多 256 KiB。完整回复用 `cx.ai().complete(messages)?`。流式调用可参考下例。

```rust
use lesportal_sdk_runtime::{ActionContext, ActionError, AiMessage};
use std::ops::ControlFlow;

fn generate(cx: &mut ActionContext<'_>, prompt: String) -> Result<String, ActionError> {
    let messages = vec![AiMessage { role: "user".into(), content: prompt }];
    let reply = cx.ai().stream(messages, |chunk| {
        // 可在这里将 chunk 转交给自己的视图，避免阻塞会话。
        let _ = chunk;
        ControlFlow::Continue(())
    })?;
    Ok(reply.text)
}
```

`AiReply` 还包含 `finish_reason`、可选的 `usage` 和子执行 `execution_id`。回调返回 `ControlFlow::Break(())` 可停止生成。首段到达前也需要取消时，创建 `AiCancellation::default()`，将克隆传给 `cx.ai().with_cancellation(...)`，从另一线程调用原对象的 `cancel()`。失败时读取 `ActionError::code()` 和可选的 `execution_id()`。

**独立窗口**自行管理 IPC。窗口模板没有上述 `ActionContext`。在会话线程发送 `Message::AiChatStart`，为每次提交分配新请求 ID，`parent` 指向仍在运行的前台执行。按请求 ID 处理 `AiChatDelta` 和 `AiChatResult`。编辑、重发或关窗时发送 `AiChatCancel`，丢弃迟到内容。若已引入同版 `lesportal-sdk-runtime`，可复用 `ai_chat_start` 和 `AiReply::from_result`。避免两个循环同时读取一条管道。

**后台 AI** 另需[后台运行](lifecycle.md)及用户在「平台设置 → AI 服务」为该插件单独开启后台 AI 授权。首次安装默认关闭。开启「每次调用前确认」时，已获授权的后台请求也会被拦截。示例用 `background_interval` 和 `background_tick` 执行一次已安排的请求。可在服务已开启、已配置连接、常规后台运行开启且无需逐次确认时安排调用并查询状态。未授权预期为 `AI_BACKGROUND_DENIED`，授权且服务正常时为 `completed`，撤销后下一次应再次被拦截。

## 向触发时的前台窗口发送组合键

公开动作使用 `risk: "privileged"`、`cancellation: "cooperative"`，必需特性包含 `actions.cancel`。将 `input.foregroundChord` 同时加入必需特性与权限。下例是 `extensions` 的内容，`refresh` 对应清单中的动作 ID。

```json
{"input.foregroundChord":{"refresh":"Ctrl+R"}}
```

每个动作绑定一个固定组合，可用 `Ctrl+Home`、`Ctrl+End`、`Ctrl+Shift+Tab`、`Ctrl+Tab`、`Ctrl+R`、`Ctrl+Shift+T`、`Ctrl+T`、`Ctrl+W`。动作中调用 `cx.send_foreground_chord()?`。Host 根据触发快照找到原窗口，按清单发键。期间用户切走或原目标无法确认时取消，不要重新定位到新前台或自动重试。

## 切换触发窗口的置顶状态

同样使用可协作取消的高风险公开动作和 `actions.cancel`，并设置 `retrySafety: "notDeclared"`。将 `windows.foregroundTopmost` 加入必需特性与权限。在 `extensions` 中列出动作 ID。

```json
{"windows.foregroundTopmost":["toggle-pin"]}
```

`cx.toggle_foreground_topmost()?` 返回核对后的置顶状态。Host 只管理一个置顶窗口，切换目标时先解除旧目标。目标已由其他应用置顶时保持原状，报告 `TOPMOST_OTHER_OWNER`。

组合键、置顶和首窗交接不能绑定到同一个动作。组合键和置顶请求只携带执行 ID，同一次执行的重复请求共用回执。协商 `diagnostics.events` 后可按执行 ID 查 `CHORD_*`、`TOPMOST_*` 及可取得的 `WIN32_*` 错误码。

## 剪贴板回贴与独立历史目录

回贴动作使用 `privileged` 和 `cooperative`，声明 `actions.cancel`、`clipboard.paste` 必需特性及 `clipboard.paste` 权限。完成[窗口交接](ui.md#插件窗口前台交接)后保持动作在途，等待用户选择。

1. 从插件前台窗口写入剪贴板，记录该次写入的 Windows 序号。允许 Host 恢复前台，发送 `clipboard.paste.request`，携带 `executionId`、`sequence` 及插件自身的 `panelWindow`。原目标由 Host 记录。
2. 同一执行至多发键一次。`clipboard.paste.result` 的 `sent` 只表示已发出按键。`targetUnavailable`、`clipboardChanged`、`inputRejected` 时保留步骤和可取得的 `systemCode`，提示用户检查目标或剪贴板。
3. 收到回执后收窗，提交不含剪贴板正文的状态。用户主动收起时结束交互并发送 `action.cancelled`。

需要跨版本共享历史时，声明必需特性 `storage.privateHistory`，读取 `LESPORTAL_PLUGIN_HISTORY_DIR`。此目录独立于升级快照，探测及候选待切换期间不要改写。自行处理旧格式兼容、未知版本保护和派生文件清理。若还需跳转后台设置，协商 `runtime.backgroundSettings`，从已接受的交互动作发送 `runtime.backgroundSettings.open` 和当前执行 ID。

## 截图动作的桌面交互会话

在清单中声明 `screen.capture` 权限、`desktop.interaction` 和 `actions.cancel` 必需特性，动作使用 `privileged` 和 `cooperative`。需要首窗交接时采用 `mode: "capture"`。

1. 接收普通或协商后的前台调用，发送 `action.accepted`，再以相同 `executionId` 发送 `desktop.interaction.begin`。每次执行至多创建一个会话。
2. 等 Host 确认入口退场及桌面合成。仅当 `desktop.interaction.ready` 的 `error` 为空时，才取屏并准备选择层。若有首窗交接，此时再发 `windows.foreground.ready`。遇到 `INTERACTION_BUSY`、`INTERACTION_DENIED`、`INTERACTION_UNAVAILABLE` 或 `INTERACTION_NOT_READY` 时停止取屏并报告失败。
3. 关闭选择层、转入滚动截取或录制时发送 `desktop.interaction.end`，归还右键。处理取消时清理窗口和临时资源并回复 `action.cancelled`。按用户选择保存或复制图片，IPC 结果只返回完成方式、尺寸等元数据。

## 分清模拟结果和实机结果

模拟器只协商本版本支持的特性。缺少必需特性时会在启动插件前报错。能力查询返回空列表，AI 请求返回 `AI_NOT_CONFIGURED`。

插件须先协商 `publicAction.invoke`，并为当前父执行回复 `Accepted`，才能发送 `PublicInvoke`。`request_id` 只允许 1–128 个 ASCII 字母、数字、`_` 或 `-`。执行阶段未协商该特性、父执行不匹配、未先接单或请求 ID 无效时，模拟器返回 `PROTOCOL_INVALID`。

合法请求会收到带原 `request_id` 和 `parent` 的 `PublicResult`。清单未申请 `publicAction.invoke` 权限时返回 `PERMISSION_DENIED`。已申请时，模拟器没有其他插件可调用，返回 `ACTION_UNAVAILABLE`。两种情况下 `child` 和 `output` 都为空，父执行可继续处理错误并返回结果。实际授权、依赖匹配、队列上限和子调用需要在 Host 中验证。

前台组合键、置顶会取消，步骤为 `NO_DESKTOP`。直接回贴返回 `targetUnavailable`，桌面交互返回 `INTERACTION_UNAVAILABLE`。已协商首窗交接的动作会更早返回 `NO_INTERACTIVE_DESKTOP`。这些结果不能证明桌面能力在 Host 中可用。请用户在 Host 复核成功路径、途中切换目标、取消和授权变化，并按[打包与验收](packaging.md)记录结果。
