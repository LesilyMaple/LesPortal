# AI 文本服务提供者

这个独立的 Windows x64 插件向 LesPortal 注册 `ai.chat` 1.0。用户在平台设置保存自己的服务连接，业务插件通过 SDK 发送文本消息和接收结果。支持 DeepSeek 官方接口以及实现相同模型列表、文本生成协议的 HTTPS 服务。

## 连接和调用

1. 在插件库导入提供者 ZIP，信任并启用。在「平台设置 → AI 服务」选择 DeepSeek，或填写兼容服务的 HTTPS 根地址。地址可以带路径前缀，例如 `https://example.org/v1`。
2. 填写并保存自己的 API Key，按设置页引导绑定已安装的提供者。点击获取模型会向已选地址发起 `GET /models`。也可按服务商提供的信息手填模型 ID。
3. 点击验证会向所选模型发起一次可能计费的真实请求，发送固定文本 `Reply with OK.`，输出上限为 64 tokens。在 DeepSeek 官方域名验证时关闭思考模式。收到有效的非空可见文本后通过验证。[DeepSeek 文本生成](https://api-docs.deepseek.com/api/create-chat-completion/) · [模型列表](https://api-docs.deepseek.com/api/list-models/)
4. 通过已声明 `ai.chat` 的消费插件发起动作。业务动作提交给当前连接的内容会发送至该服务商，计费规则由服务商决定。常规调用和取消经过 Host，提供者仅为当前执行领取配置。关闭或更换默认连接后的行为见主项目运行手册。

每次生成只连接已配置的地址。重定向直接结束请求，失败后由用户决定是否重新发起。完整和流式调用都返回可见文本和结束原因。服务商提供 token 总量时，结果可以含 `promptTokens`、`completionTokens`、`totalTokens`。流式调用按 SSE 记录转发可见文本片段，只有结尾完整才返回最终结果。

取消会中断本地请求并关闭上游连接。服务商可能已处理或计费部分请求。断流、上游中止、余额不足、鉴权失败和限流可以按执行 ID 在本地诊断中追查。失败步骤以及可得的 HTTP/Windows 数字码会被记录，Key、服务商响应正文和用户输入均不会写入提供者日志。[DeepSeek 错误码](https://api-docs.deepseek.com/quick_start/error_codes/)

## 构建与打包

在项目根目录打开 Windows x64 MSVC 开发命令行。以下命令生成独立插件，打包时请选择尚未存在的 ZIP 路径。

```bat
cargo build -p lesportal-ai-provider -p lesportal-sdk --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\Package-Plugin.ps1 -Manifest plugins\ai-provider\package\manifest.json -Executable target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-ai-provider.exe -OutputZip target\ai-releases\rebuild\LesPortal-AI-Provider-0.1.0-win-x64.zip -Sdk target\m4-build\cargo\x86_64-pc-windows-msvc\release\lesportal-sdk.exe
```

## 用户实机验收

协议解析回归可由用户在上述开发命令行运行 `cargo test -p lesportal-ai-provider --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo`，预期通过跨行 SSE、上游中止、验证缺少可见文本三项。

| 操作 | 预期 |
| --- | --- |
| 离线启动 Host，在设置编辑连接但不发起调用 | 本地功能照常使用，提供者不发起探测或下载 |
| 用有效 Key 获取模型，选择可用模型并验证 | 显示该服务实际返回的模型列表，验证有独立执行记录 |
| 用无效 Key 或无余额的账号发起请求 | 按服务商应答提示修复，诊断关联执行 ID、失败步骤和 `HTTP_401` 或 `HTTP_402` |
| 从消费示例分别发起完整和流式调用，输入中包含中文 | 返回可见文本；流式片段保持顺序、中文字符完整，成功只记录一次 |
| 在生成过程中取消或断开网络，然后恢复连接 | 停止接收后续片段，分别得到取消或失败终态，重试需要重新发起 |
| 用受控的兼容端点返回重定向、SSE 半途关闭或中止原因 | 重定向目标不会收到请求；部分正文不能让任务显示成功 |
| 为请求输入独一的识别文本，再查本地任务历史和诊断 | 通过执行 ID 能定位失败步骤，提供者诊断中没有识别文本、响应正文或 Key |

## 锁定依赖

以下第三方库均已存在于原工作区锁文件，本插件直接引用其锁定版本。维护情况按 2026-12-02 查询的上游仓库记录填写，日期为最近的仓库推送日期（UTC），含多包仓库中的其他子项目。

| 库及版本 | 用途与选择原因 | 上游维护记录 |
| --- | --- | --- |
| bytes 1.12.2 | 请求、响应的字节缓冲，与 Hyper 的数据帧类型一致 | 2026-11-17 推送，未归档。[Tokio bytes](https://github.com/tokio-rs/bytes) |
| http-body-util 0.1.5 | 逐帧读响应并限制字节数，沿用 Hyper 的 body 接口 | 2026-11-13 推送，未归档。[http-body](https://github.com/hyperium/http-body) |
| hyper 1.12.0 | HTTP/1.1 客户端与独立连接驱动，允许取消单个上游请求 | 2026-12-01 推送，未归档。[Hyper](https://github.com/hyperium/hyper) |
| hyper-rustls 0.27.10 | 用系统根证书验证 HTTPS，复用已有的 Rustls 连接器 | 2026-11-29 推送，未归档。[hyper-rustls](https://github.com/rustls/hyper-rustls) |
| serde_json 1.0.154 | 解析服务商 JSON 和 SSE 事件，与平台协议共用表示 | 2026-11-16 推送，未归档。[serde_json](https://github.com/serde-rs/json) |
| tokio 1.54.1 | 网络 I/O、可取消任务、限时等待和有界队列，与 Hyper 配套 | 2026-12-02 推送，未归档。[Tokio](https://github.com/tokio-rs/tokio) |
| tower-service 0.3.3 | 调用 HTTPS 连接器的标准 `Service` 接口，按请求持有连接 | 2026-06-22 推送，未归档。[Tower](https://github.com/tower-rs/tower) |
| url 2.5.8 | 解析并限制 HTTPS 根地址，保留用户指明的路径前缀 | 2026-11-30 推送，未归档。[rust-url](https://github.com/servo/rust-url) |
