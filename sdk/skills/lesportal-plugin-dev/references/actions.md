# 设计和实现动作

在 `plugin/package/manifest.json` 的 `actions` 中声明动作，顶层启用 `actions` 角色和 `actions.invoke` 特性。短同步动作可从 `minimal` 开始。每次修改同时检查清单、`plugin/src/main.rs` 的 `Plugin::invoke` 和合成输入。需要独立窗口及异步会话时，参考[窗口模板](ui.md)。

## 标识与入口

- 每项填写稳定的 `actionId`、完整 SemVer `contractVersion`、中文资源键 `titleKey` 和 `visibility`。保持已有动作 ID 有助于保留快捷键、轮盘和命名配置。公开输入输出或行为发生不兼容变化时，建议提升契约主版本并说明迁移方法。
- `visibility` 可为 `public` 或 `private`。用户可调用的动作设为 `public`。第三方跨插件调用还要求目标为 `readOnly`，调用方声明依赖并具备 `publicAction.invoke` 权限和特性。详见[能力接口](capabilities.md)。
- `supportedEntrypoints` 可选 `palette`、`wheel`、`shortcut`，分别对应命令面板、轮盘和全局快捷键。省略表示都支持，`[]` 关闭这三个入口。未知、重复或 `null` 值都会被拒绝。用户决定实际开关、槽位和按键。只限制这三个入口不会阻止跨插件调用。

## 动作图标

在动作库中，用户可以单独更换动作和命名配置的图标。插件有多个公开动作时，请为每项提供容易区分的默认图标。单动作插件也可以声明。无窗口插件只需修改清单。

1. 在 SDK 根目录运行 `.\lesportal-sdk.exe icons` 列出全部图标，或运行 `.\lesportal-sdk.exe icons "脚本 终端"` 筛选。可搜索中文名、英文 ID、分类和用途，多个词需同时匹配。每行以制表符分隔 ID、中文名和分类。第一列可直接复制，例如 `square-terminal`。
2. 将映射合并到清单**顶层**的 `extensions`，保留已有扩展。下面示例只含 `echo` 和 `settings-summary` 两个公开动作。完整声明见 `new action`、`new ai` 和 `new window` 生成的清单。

```json
{
  "extensions": {
    "lesportal.actionIcons": {
      "echo": "message-square-text",
      "settings-summary": "settings-2"
    }
  }
}
```

3. 执行 `check` 后重编并打包。键必须是本插件已声明的公开 `actionId`，值必须精确匹配内置 ID，区分大小写。不填文件路径、网址、SVG 内容或图片数据。仅引用 ID 无需随包添加资源。多公开动作缺少默认图标时，`check` 和 `package` 会提示并继续。结构不正确、私有或未知动作、未知图标会被拒绝。

Host 按图标 ID 和目录分类选用八套明暗配色。例如 `folder` 用琥珀，`square-terminal` 用靛蓝，`keyboard` 用松青。清单值始终是图标 ID，无需传颜色、背景形状或脚本专用特性。旧版 Host 可忽略不识别的展示扩展。保留稳定的动作 ID，避免升级时丢失用户选择。

用户选择的图形、图标色和背景色分别按轮盘单格、命名配置、动作的顺序取值。某一格只改背景后仍跟随动作的图形，改动也只影响该格。未手选图形时，Host 使用可用的自动图标或清单默认值，再按原有显示方式回退。要在自己窗口中为插件内部条目选图，见[图标选择器](ui.md#在独立窗口选择图标)。

## 接收命令面板正文

以[快速开始](quickstart.md)里的英文大写插件为例。保留 `minimal` 的公开动作 `echo` 和输入字段 `text`，将下面两个字段合并到清单**顶层**。已有其他特性或扩展时保留原值，避免重复键。该动作要支持 `palette` 入口。

```json
{
  "optionalFeatures": ["palette.textInput"],
  "extensions": {
    "palette.textInput": {
      "echo": {"field": "text", "match": "nonEmptyText"}
    }
  }
}
```

目标字段必须是声明过的非敏感字符串。保留原有的 `OCR_UNAVAILABLE` 分支，替换其后的普通 `"echo"` 分支。

```rust
"echo" => {
    let text = input["text"].as_str().ok_or(ActionError::new("TEXT_REQUIRED"))?;
    Ok(json!({ "text": text.to_ascii_uppercase() }))
},
```

重新编译打包后，在命令面板中输入 `Hello` 并选择该动作的正文候选，Host 才把正文传给插件。预期动作结果为 `{"text":"HELLO"}`。普通标题搜索仍可使用默认参数。这个例子不需要选区、剪贴板或网络权限。

## 输入和输出

- `input` 根类型必须是 `object`。输入和输出均使用 SDK 的类型定义，支持 `object`、`array`、`string`、`boolean`、`integer`、`number`。数组必须有 `items`。对象的 `properties` 按字段声明，`additionalProperties` 默认 `"reject"`，确需扩展时可用 `"allow"`。
- 在单个字段上设 `required: true` 表示必须出现，`nullable: true` 表示允许显式传 `null`。字符串用 `minLength`、`maxLength` 限制字符数，数值用 `minimum`、`maximum` 限定闭区间。`enum` 必须是非空数组，所有候选值都要符合字段定义。敏感值见[隐私与诊断](security.md)。
- `defaults` 是动作级的可选对象，只填合法的默认参数。Host 直接触发时可用这些值，`simulate` 直接校验传入文件，必须给出完整必填参数。业务代码自行处理缺省的可选字段。
- Host 按 `input.properties` 生成参数表单。没有声明字段时不显示表单，仅允许额外字段的动作仍可使用高级 JSON 输入。根输入标为 `sensitive` 或没有可保存字段时，表单只支持执行一次。有可选敏感字段时，省略这些字段可保存其余公开参数。Host 在写入前仍会核对实际输入和敏感字段，不能通过 JSON 绕过限制。`Schema::allows_additional_properties()` 和 `Schema::accepts_public_value()` 可用于判断是否允许额外属性及是否可能提供不含敏感值的输入。
- 只在确有需要时加 `"contextInputs":{"selection":"text","app":"source"}`。两项可分别使用，各自需要 `context.selection`、`context.app` 权限，目标必须是互不重复的非敏感字符串字段。显式命名配置中已有的值和面板正文已填入的字段优先。缺失必需上下文且无可用值时，Host 会阻止调用。去掉不适合真实输入的示例默认值，并按实际数据调整长度。

## 执行策略与结果

| 字段 | 选择规则 |
| --- | --- |
| `risk` | 如实选择 `readOnly`、`write`、`destructive` 或 `privileged`，后两者适用[高风险策略](security.md) |
| `concurrency` | 冲突时拒绝用 `rejectDuplicate`，依次执行用 `queue`。允许并行用 `parallel` 并设 `maxParallel` 为 2 至 32。安全替换 `safeReplace` 要求协作取消 |
| `allowedConcurrency` | 可选。只列出用户可以另选且插件实际支持的策略，同样受并行上限和取消条件约束 |
| `cancellation` | 不能取消时填 `unsupported`。填 `cooperative` 必须在 `requiredFeatures` 加入 `actions.cancel` 并实际响应取消 |
| `retrySafety` | 重复执行不会造成额外影响时才填 `idempotent`。有重复写入、发送或切换风险时用 `notDeclared` |
| `feedback` | 可选 `task` 或 `window`。用户可覆盖反馈偏好。常规成功保持安静 |

同步运行时串行调用 `invoke`。仅修改并发和取消字段不会让同步业务代码并行执行或在阻塞时响应取消。需要这些能力时，按[会话与生命周期](lifecycle.md)处理在途工作。

返回 `Ok(Value)` 前核对 `output`。类型不符或在默认拒绝额外字段的对象中多返回字段，都会得到 `OUTPUT_INVALID`。业务失败用稳定错误码，例如 `Err(ActionError::new("TEXT_REQUIRED"))`，错误码规则和排查步骤见[隐私与诊断](security.md)。
