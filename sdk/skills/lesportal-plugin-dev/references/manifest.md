# 编写插件清单

从[快速开始](quickstart.md)生成工程后，编辑 `plugin/package/manifest.json`。先列出要交付的动作，删除用不到的示例动作、设置、依赖和权限，再同步修改 Rust 分派逻辑。模板在编译时嵌入清单，每次修改都要重新编译并[打包](packaging.md)。

## 必填字段

清单使用 UTF-8 JSON，最多 256 KiB、32 层嵌套和 256 个动作。对象内禁止重复键。顶层和动作对象会拒绝未知字段。下面各行列出的字段都要保留，即使某些数组为空。

| 字段 | 当前约束 |
| --- | --- |
| `manifestVersion`、`target` | 分别为 `{"major":1,"minor":0}` 和 `{"os":"windows","arch":"x86_64"}` |
| `pluginId`、`version` | 插件永久 ID 和完整 SemVer 版本，如 `org.example.notes`、`0.1.0`。同一插件升级保留 ID，递增版本 |
| `name`、`publisher`、`license` | 显示名、至少含 `name` 的发布者对象、许可证标识。发布前把示例值换成自己的信息 |
| `entrypoint` | 包内相对 EXE 路径。额外资源用可选的 `packageFiles` 登记 |
| `hostApi` | 当前 Host API 为 `0.1.0`。模板范围为 `{"minInclusive":"0.1.0","maxExclusive":"0.2.0"}`，下界包含、上界排除 |
| `wireProtocol` | 当前 IPC 使用 `{"major":1,"minMinor":0,"maxMinor":0}`。Host 与插件要有共同协议版本 |
| `requiredFeatures`、`optionalFeatures` | 必需和可选的会话特性，两组各自去重、互不重叠。必需特性缺失会阻止运行。可选特性只在双方协商后使用 |
| `roles`、`actions` | 角色非空且不重复。每个[动作](actions.md)都要在 `actions` 声明 |
| `dependencies`、`requestedPermissions` | 外部依赖和[权限](security.md)分别声明，不需要时各写 `[]`。申请权限与协商特性是两件事 |
| `dataSchemaVersion` | 标准数据格式的非负整数版本。模板从 `0` 起，格式变化见[数据迁移](lifecycle.md) |

插件 ID、动作 ID、窗口 ID、能力 ID、依赖 ID 和设置键都限 1 至 128 个 ASCII 字符。用点分隔非空段，每段只允许小写字母、数字和连字符，连字符不能位于段首或段尾。同一列表内的 ID 或键不得重复。建议使用自己控制的反向域名作为插件 ID 前缀。显示名可以改，已发布的 ID 要保持稳定。

## 按用途补全声明

- `actions`、`windows`、`capabilities` 三个角色分别与同名非空数组对应。窗口项包含 `windowId` 和 `titleKey`。能力项的 `actionId` 必须指向本插件的公开动作。后台服务另加 `backgroundServices` 角色和 [`runtime` 策略](lifecycle.md)。
- `resources.zh-CN` 以资源键映射中文标题。例如动作的 `titleKey` 为 `action.echo`，对应 `"resources":{"zh-CN":{"action.echo":"回显文字"}}`。缺译时动作可能直接显示资源键。
- `extensions["lesportal.actionIcons"]` 可按公开动作 ID 提供[默认图标](actions.md#动作图标)。它仅影响显示，不需要权限或会话特性。不要在 `actions[]` 里加 `icon` 字段。脚本动作专用的 `scriptActions.icons.v1` 不对第三方插件开放。
- 可填 `description` 说明用途。在 `extensions` 中可用 `"lesportal.metadata":{"author":"示例团队","publishedAt":"2026-12-09T10:00:00+08:00"}` 标明作者和实际发布时间。时间使用带时区的 RFC 3339。
- 使用 [`settings`](security.md) 配置普通值或敏感值。Host 专为脚本动作、翻译来源实现的 `scriptActions.*`、`translation.sources.v1`、`translation.sources.uapi.v1`、`translation.sources.extra.v1`、`translation.sources.public.v1` 与特定插件身份绑定。第三方使用公开的[能力接口](capabilities.md)和[窗口模板](ui.md)，保留自己的插件 ID。

## 声明更新源

用 GitHub Releases 发布插件时，把下面的键合并到清单已有的 `extensions` 对象中。将示例地址换成自己控制的公开仓库。未启用在线更新时省略这个键。

```json
{
  "extensions": {
    "lesportal.updateSource": "https://github.com/example/notes"
  }
}
```

填写单个仓库首页地址，允许末尾带 `.git` 或 `/`。不要附带登录信息、端口、查询参数或片段，也不要填 Release 页面、下载链接或分支路径。空字符串和 `null` 都会使清单校验失败。每次修改清单后重新编译并[打包发布](packaging.md#通过-github-releases-分发更新)。

多个插件可以声明同一仓库。用户在「插件管理 → 更多 → 更新源」中指定的地址优先于清单声明，清空并保存后恢复默认。已有插件无需改包也可手动指定仓库。旧版 Host 会忽略这项扩展，仍可手动导入 ZIP。清单顶层不能添加 `updateSource`。

## 限定依赖的影响范围

每项依赖提供 `dependencyId`、`kind`、`targetId`、`versionRange` 和布尔值 `required`。版本范围沿用 `hostApi` 的上下界写法。依赖内的 `requiredFeatures` 约束目标，与顶层会话特性分开。

| `kind` | `targetId` | 比较的版本 |
| --- | --- | --- |
| `hostApi` | `host` | Host API |
| `capability` | 能力 ID，如 `sdk.timer` 或 [`ai.chat`](capabilities.md#使用平台-ai-服务) | 插件提供或 Host 内置的能力版本 |
| `publicAction` | `pluginId/actionId` | 对方公开动作的 `contractVersion` |

`affectedActionIds` 非空时只约束列出的本插件动作，即使 `required` 为 `false`，缺少依赖也会阻止这些动作。数组为空或省略时，`required: true` 影响整个插件，`required: false` 允许插件自行处理缺失。建议只约束真正依赖该能力的动作，避免形成循环依赖。

## 排查兼容问题

遇到 `MANIFEST_INVALID` 先看字段路径。例如 `/actions/0` 指第一个动作。清单校验通过后，还需确认目标 Host 支持声明的字段、API、IPC 和必需特性。发布说明应分别写明验证过的 Host 版本和插件版本。产品发行号、Host API、插件版本、动作契约版本和数据版本各有用途，避免同步套用一个版本号。
