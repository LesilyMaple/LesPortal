# 中英翻译插件

插件 `org.lesportal.translation` 提供「有道查词」和「AI 翻译」两个独立动作。安装插件后可以分别绑定轮盘或快捷键。原「翻译文本」的动作 ID `translation.open` 和已有绑定继续指向 AI 翻译。「有道查词」使用新的 `translation.youdao`，无需配置平台 AI 或个人 Key。

## 从哪里开始翻译

| 入口 | 操作 |
| --- | --- |
| 命令面板直接输入 | 粘贴 `take off`，选择「有道查词（使用面板输入的文字）」查看有道返回的词条。选择「AI 翻译（使用面板输入的文字）」则将面板原文交给平台 AI。仅在选定动作后发送。 |
| 外部选区 | 在浏览器或编辑器选中文字，通过已绑定的动作呼出。可读取的选区自动查询，取不到选区时在窗口内输入或粘贴。 |
| 手动输入 | 搜索完整动作名「有道查词」或「AI 翻译」并打开。首次打开且没有选区时，光标位于原文框。`Enter` 换行，`Ctrl+Enter` 提交，`Esc` 关闭。 |

同一动作再次空唤起时，窗口保留原文和正在处理的请求。切换动作会取消上一次查询。单次原文上限为 10,000 个 UTF-16 单元，Host 外部选区上限为 4,096 个单元。

## 有道词条与整句

原文作为查询参数随一次 HTTPS 请求发往 `dict.youdao.com/jsonapi`。插件直接读取 JSON，自动识别中英词条，显示可取得的词性、释义、英美音标和双语例句。整句译文取自有道返回的 `fanyi.tran`。句子只有相关词或例句时，窗口会提示未取得整句译文。查询失败时可重试，也可以点击「复制原文并打开有道翻译」，再将原文粘贴到有道网页中。

该入口见于开源客户端，接口格式、服务可用性和整句覆盖范围可能变化。有道词典服务条款限制程序化提取数据，个人用途也需确认有道允许这一用法。官方文本翻译 API 另有应用 ID 和签名要求。[客户端源码](https://github.com/baotiao/MyTranslator/blob/master/translate.py#L72-L105) · [有道词典服务条款](https://c.youdao.com/dict/law/youdao_dict_service.html) · [官方文本翻译 API](https://ai.youdao.com/DOCSIRMA/html/trans/api/wbfy/index.html)

## 设置和诊断

使用「AI 翻译」时，先启用[官方 AI 文本服务提供者](../ai-provider/README.md)，在「平台设置 → AI 服务」配置默认连接、模型和凭据。每次提交使用当时的默认连接，服务商按所选账户计费。默认自动识别方向，也可以选「英译中」或「中译英」。英译中对词语给释义与可选例句，对句段给完整译文。中译英先显示首选译法，可附备选及其使用场景。

失败可按执行 ID 在任务中心和插件缓存中的 `translation-diagnostics.log` 查阅。诊断只记录步骤、错误类别和可取得的系统码或 HTTP 状态码。有道原文作为敏感输入处理，任务回执仅包含本次操作的状态。

## 组件与源码

窗口沿用项目的[共享标题栏](../../crates/ui/src/titlebar.rs)、亮暗主题和[滚动容器](../../crates/ui/src/scroll/container.rs)。多行编辑、方向选择和提交按钮来自 GPUI Kit。词条卡片需要并列显示英美音标、逐条显示释义与例句，使用现有文本和布局组件在插件的[结果视图](src/ui/presentation.rs)内组合。[窗口交互](src/ui.rs) · [有道查询和解析](src/youdao.rs) · [AI 提示词和输出校验](src/translation.rs) · [会话](src/session.rs) · [动作清单](package/manifest.json)

有道客户端采用工作区 AI 提供者已经锁定的 HTTPS 依赖，以复用相同的 Windows 系统证书、连接管理和异步取消方式。下列日期为上游仓库最近推送日期，核对于 2026-12-03。

| 插件新增直接依赖 | 用途 | 上游维护记录 |
| --- | --- | --- |
| `bytes 1.12.2` | 请求体字节缓冲 | [tokio-rs/bytes，2026-11-17](https://github.com/tokio-rs/bytes) |
| `http-body-util 0.1.5` | 构造空请求体并读取有上限的响应 | [hyperium/http-body，2026-11-13](https://github.com/hyperium/http-body) |
| `hyper 1.12.0` | HTTP 请求与响应 | [hyperium/hyper，2026-12-02](https://github.com/hyperium/hyper) |
| `hyper-rustls 0.27.10` | 校验 HTTPS 证书并建立 TLS 连接 | [rustls/hyper-rustls，2026-11-29](https://github.com/rustls/hyper-rustls) |
| `tokio 1.54.1` | 可取消的查询任务及超时 | [tokio-rs/tokio，2026-12-02](https://github.com/tokio-rs/tokio) |
| `tower-service 0.3.3` | 调用 HTTPS 连接器 | [tower-rs/tower，2026-06-22](https://github.com/tower-rs/tower) |
| `url 2.5.8` | 对包含中文、空格或标点的查询参数编码 | [servo/rust-url，2026-11-30](https://github.com/servo/rust-url) |

## 用户实机验收

| 操作 | 预期结果 |
| --- | --- |
| 在未配置平台 AI 的环境里，从面板用「有道查词」分别查 `draft`、`take off` 和「草稿」 | 有道独立发起查询，命中的词条显示相应释义。有音标、例句时可查看。 |
| 分别查询 `The meeting has been moved to Friday.` 和「前天订的雨伞刚刚送到了。」 | 只有收到与完整原文对应的有道译文，才算该方向的整句直连验收通过。记下未返回整句、服务故障或未收录的提示。 |
| 离线后提交有道查询，恢复网络并重试。点击「复制原文并打开有道翻译」后粘贴 | 故障可定位到本次执行和失败步骤。手动打开原站后可粘贴完整原文。 |
| 开启任务详情留存，查询一个可辨认的短语，随即改用另一个来源 | 上一次回复不会写入新窗口状态。有道任务详情与诊断里均无查询原文、完整请求 URL 或译文。 |
| 在外部先选中一句话，再打开命令面板并输入另一句英文，选带「使用面板输入的文字」的翻译候选。再试普通动作名及带换行的段落 | 带正文的候选发送面板中输入的原文。普通动作按选区或空窗处理。窗口带入的段落可以逐行核对。 |
| 通过轮盘或快捷键翻译英文单词 `draft`、一个英文段落和中文句子「能帮我看一下吗？」 | 单词显示相应释义，段落得到完整中文，中文得到自然英文。可切换方向并用 `Ctrl+Enter` 重译。 |
| 在请求返回前更改原文并重新提交，再试在生成期间不选文字重新呼出，最后取消任务或关窗 | 改词后只显示当前原文的结果。任务取消或关窗后没有旧译文回填。空唤起复用已有窗口，同一笔请求继续生成，任务中心可核对 AI 调用次数。 |
| 在 100%、150% 缩放和亮、暗主题下，用 Tab 在原文、方向和按钮之间移动，用中文输入法输入后换行，再翻译长段落 | 正文和辅助文字可读，焦点与方向选中态清晰，结果区可滚动，输入法确认不会意外提交译文。 |
| 在可丢弃的配置中使用无效 Key，执行一次翻译。再恢复正确连接并在原窗口重试 | 失败提示指向平台 AI 设置，任务和本地诊断能关联本次调用并隐去正文。重试使用恢复后的连接。 |

开发者可在 Windows x64 MSVC 环境执行 `cargo test -p lesportal-translation --locked --offline --release --target x86_64-pc-windows-msvc --target-dir target/m4-build/cargo`，预期译文校验、方向、UTF-16 长度边界和有道离线响应解析用例通过。
