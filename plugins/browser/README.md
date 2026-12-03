# 浏览器操作

在 LesPortal 的插件管理中导入独立 ZIP，确认来源和 `input.foregroundChord` 前台按键权限后启用。插件需要支持该权限的 Host。它使用触发时取得焦点的外部窗口，组合键的实际含义由接收它的应用决定。

| 公开动作 ID | 面板显示名称 | 发给原窗口的组合键 |
| --- | --- | --- |
| `browser.scroll.top` | 浏览器：回到顶部 | Ctrl+Home |
| `browser.scroll.bottom` | 浏览器：跳到底部 | Ctrl+End |
| `browser.tab.previous` | 浏览器：上一个标签 | Ctrl+Shift+Tab |
| `browser.tab.next` | 浏览器：下一个标签 | Ctrl+Tab |
| `browser.page.refresh` | 浏览器：刷新页面 | Ctrl+R |
| `browser.tab.restore` | 浏览器：恢复关闭的标签 | Ctrl+Shift+T |
| `browser.tab.new` | 浏览器：新建标签 | Ctrl+T |
| `browser.tab.close` | 浏览器：关闭当前标签页 | Ctrl+W |

八项动作各有独立的轮盘槽位和全局快捷键绑定选项。表中列出的是插件要发送的按键。呼出快捷键在 LesPortal 中由用户指定。

任务显示「已完成」表示 Host 已核对目标并确认本次组合键进入系统输入流。页面滚动、刷新和标签变化由接收应用处理。[Windows SendInput 说明](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput)

## 用户实机验收

1. 在浏览器窗口 A 打开三个可丢弃、标题不同的标签，其中一个使用有滚动条的长页面，再开一个窗口 B。先在 A 的页面正文取得焦点。记住当前标签、顺序及总数。
2. 从 A 呼出命令面板，按中文名或完整动作 ID 依次调用八项。上下滚动到两个端点，前后各移动一个标签，刷新当前页一次，新建一个标签，关闭它，再恢复它。每次均应在面板收起后作用于 A，B 保持原状。
3. 在轮盘配置的不同槽位分别绑定这些动作，在 A 逐个触发并核对同一组结果。再为各动作设置空闲的全局呼出快捷键，例如 Ctrl+Alt+1 至 Ctrl+Alt+8，回到 A，逐项按下并松开。每次应只执行一次。若将表中的输出组合注册为 LesPortal 的全局热键，相关发送会取消，诊断步骤为 `CHORD_OUTPUT_HOTKEY_REGISTERED`。
4. 验证中途切换。关闭面板的失焦收起选项，从 A 呼出面板并选好「关闭当前标签页」，切到 B，再点回同一个面板提交。另试提交后在面板退场期间切到 B。轮盘可在手势期间切换，全局快捷键可在按下后暂时按住呼出修饰键，立即用鼠标切到 B 再松开。切换发生在发键前时，A、B 的标签数应都保持原值，LesPortal 应保持打开。按任务中心的执行 ID 对照「已取消」和本地诊断中的 `CHORD_TARGET_CHANGED`。如果等松键超时，则显示 `CHORD_WAIT_FOR_KEY_RELEASE`。Windows 提供的系统错误码记录为 `WIN32_*`。
5. 在有多行内容的文本编辑器中，从同一窗口触发「回到顶部」和「跳到底部」，核对编辑器收到 Ctrl+Home 和 Ctrl+End。最后从 LesPortal 自身呼出面板并提交关闭标签动作，应取消且保留 Host 窗口。

如果长时间停在面板才提交，`CHORD_HISTORY_LOST` 表示这次触发已超出前台历史的保留范围。`CHORD_HISTORY_SYNC_TIMEOUT` 表示发键前未及时收到前台观察回执。这两种情况都会取消，重新呼出动作可取得新的目标快照。
