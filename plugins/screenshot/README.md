# LesPortal 截图插件

在 Windows 10/11 x64 上运行「截图（框选）」，可以冻结当前桌面，选择一个窗口或拖出区域，然后标注、复制、保存或钉在桌面。完整版还支持离线中文 OCR、二维码、滚动长截图和区域录屏。命令面板、鼠标轮盘与用户绑定的快捷键共用一个动作 `screenshot.region`。插件 ID 为 `org.lesportal.screenshot`。[插件清单](package/manifest.json)

## 安装与升级

| 发行包版本 | 可用功能 |
| --- | --- |
| 0.1.9 | 框选、窗口识别、取色、七种标注、复制、另存 PNG/JPEG、钉图 |
| 0.2.9 | 包含第一期功能，增加离线 OCR 和二维码 |
| 0.3.9 | 包含第二期功能，增加手动滚动长截图 |
| 0.4.9 | 包含第三期功能、区域录屏、预览和 MP4 另存，录制中使用 LesTool 原版布局与按钮图标 |

1. 使用支持 `desktop.interaction` 和受管资源清单的 LesPortal Host。四期均可独立安装。完整版 `LesPortal-Screenshot-0.4.9-win-x64.zip` 带齐识别模型、字典和媒体工具。与支持 `windows.foregroundHandoff` 的 Host 配合时，光标所在屏幕的框选层取得键盘焦点后才能开始选区，其他屏幕可继续参与跨屏框选。
2. 打开「插件库 → 导入 ZIP」，核对名称、来源、受管内容 SHA-256 和声明权限 `screen.capture`。选择「信任此来源，安装并启用」。若选择「仅安装」，可稍后在插件库启用。
3. 在命令面板选择「截图（框选）」即可冻结桌面。已信任并启用的插件默认直接执行。需要逐次确认时，可在插件的高风险动作策略中选择「每次确认」，也可随时选回「使用默认（直接执行）」。轮盘和快捷键绑定使用同一策略。
4. 升级前先结束当前截图，保存或保留正在录制的内容。在「插件库 → 截图 → 选择升级 ZIP」选择所属阶段的 0.x.9，或直接升级至完整版 0.4.9。四期沿用同一插件 ID、动作 ID 和契约版本。新包的内容指纹不同，在 Host 的升级流程中核对安装来源和声明权限。[从源码构建 Host](../../README.md#从源码构建-host) · [打包入口](package.py)

## 与 LesTool 的逐项对照

本表按 LesTool 源码版本 `9839bb5` 的 XAML 和事件处理核对。前身截图插件位于 `src/Plugins/LesTool.Plugin.Screenshot/`，窗口命中代码在 `src/LesTool.Platform/Capture/WindowDetector.cs`，图标在 `src/LesTool/Assets/Icons.xaml`。安装完整版时可使用表中全部功能。

| 功能 | LesPortal 0.4.9 的操作与结果 | 对照的 .NET 源码 |
| --- | --- | --- |
| 从命令面板、轮盘或快捷键开始 | 调用「截图（框选）」即冻结各显示器。悬停描出顶层窗口，单击取整窗，在桌面空白处单击取当前显示器。拖动可跨屏框选 | ScreenshotService、SelectionSession、OverlayWindow |
| 框选与取色 | 悬停时显示橙框，框选后显示蓝框和八个手柄。框选前或拖出新选区时，取色镜显示放大像素、色块、RGB 和 HEX，此时按 `Ctrl+C` 复制 `#RRGGBB`。在框选模式中，方向键平移选区 1 个物理像素，`Shift+方向键` 向对应边扩 1 个像素 | OverlayWindow、WindowDetector、SelectionSession |
| 主工具栏 | 左组依次为形状、箭头、画笔、文字、序号、马赛克、撤销、重做。中组依次为录屏、长截图、文字识别、二维码。右组依次为钉图、保存、红叉取消、绿勾确认。二维码沿用原版文字按钮，其他工具和形状子栏使用原版图形。工具栏贴选区右下角，下方放不下时翻到选区上方。精简包只显示所属阶段的功能 | OverlayWindow.xaml、Icons.xaml |
| 形状、画笔和序号 | 点形状展开矩形、椭圆，箭头使用实心箭头尖。画笔随笔迹绘制，序号随落点递增。可调工具的粗细为 2–10，默认 4。点击色块展开六色面板，再点已选工具返回框选 | OverlayWindow、AnnotationState、AnnotationPainter |
| 文字和马赛克 | 先点文字工具，再在选区内点落点输入。`Enter` 提交本条文字，`Esc` 放弃本条输入。马赛克通过拖框作用于冻结原图，块大小约 10 个物理像素 | OverlayWindow、AnnotationPainter、ScreenshotService |
| 编辑与退出 | 在标注工具中用 `Ctrl+Z` 撤销，`Ctrl+Y` 或 `Ctrl+Shift+Z` 重做。`Esc` 依次退出正在输入的文字或笔画、展开的色板、当前工具，最后取消截图。取消静默返回桌面 | OverlayWindow、SelectionSession |
| 复制和另存 | 绿勾或画布上的 `Enter` 将合成图复制到剪贴板。保存按钮打开「保存截图」，默认在系统「图片」的 `LesPortal` 子目录建议 `screenshot-yyyyMMdd-HHmmss`。PNG 或 JPEG 可选，JPEG 质量 90。取消另存回到原选区 | ScreenshotService |
| 普通钉图 | 在选区原位按物理像素 1:1 置顶。按住左键拖动，滚轮以光标为中心按 1.2 倍缩放，范围 20%–500%。点击钉图使其获得焦点后按 `Esc` 关闭 | PinWindow |
| 文字识别 | 使用未加标注的原图。结果窗在选区所在屏居中，左边以原始像素显示原图和绿色识别框，右边列出可选文本。悬停一行高亮相应区域，可选字复制或点「复制全部」。未识别到文字时仍可查看原图和零行统计 | ScreenshotOcr、OcrResultWindow |
| 二维码 | 依次尝试原图、反色、2 倍放大和放大反色。未命中时保留选区供调整。命中后独立结果卡默认全选，点「复制」短暂显示「已复制」。仅有效 HTTP(S) 链接显示「打开链接」 | QrDecoder、QrResultWindow |
| 长截图 | 框选至少 32 × 64 物理像素，在绿色边框内滚动，采集条显示已捕获高度。跨度过大可以回滚补齐。点「完成」后可按原始像素双向滚动预览，复制后可继续保存 PNG 或钉图。保存框建议文件名 `longshot-yyyyMMdd-HHmmss.png` | LongScreenshot、LongBarWindow、LongPreviewWindow |
| 录屏准备与暂停 | 跨屏时自动取与选区相交面积最大的显示器，宽高向下取偶数，所得区域至少为 8 × 8 物理像素。选区中央的白色 3、2、1 消失后，开始录制 30 fps 的 H.264 无声视频。单行控制条显示红点、计时、暂停和停止图标。暂停后状态点变黄，再点同一按钮继续 | ScreenRecorder、RecordFrameWindow、RecordBarWindow |
| 录屏预览 | 停止后自动播放。底栏包含播放/暂停、快退、快进、时间与进度、倍速、循环、保存、丢弃。空格切播放，左右键跳 5 秒，按逗号或句号会暂停并退一帧或进一帧。`L` 切循环，双击画面最大化或还原。默认循环开启，支持 0.5、1、1.5、2、3、4 倍速 | RecordPreviewWindow |
| 保存、关闭和丢弃录像 | 保存打开「保存录屏」，默认在系统「视频」的 `LesPortal` 子目录建议 `record-yyyyMMdd-HHmmss.mp4`。取消文件选择回到预览。`Esc` 或标题栏关闭会保留录制文件，点击「丢弃」直接清理当前录像。采集或导出失败时可在插件数据目录 `recordings/<会话 UUID>` 找回已写入的文件 | RecordPreviewWindow、RecordingSessionFiles |

LesPortal 使用 GPUI Kit 和 Windows 原生存储对话框。窄屏上的工具栏会根据可用宽度换行。长钉图延续 0.4.6 的初始工作区八成高度上限。OCR 沿用离线 PP-OCRv5 模型，图像检测与行框后处理由本项目的 C++ 辅助程序实现，斜排文字的行框和识别内容可能与 RapidOcrNet 有差异。[标注工具栏](src/editor/toolbar.rs) · [图像输出](src/native.rs) · [识别结果](src/views/recognition.rs) · [OCR 推理](tools/vision/ocr.cpp) · [录屏预览](src/live/player/toolbar.rs)

录屏在倒计时结束和每次继续前重新核对选区及显示器。仅采集索引变化时使用新索引；如果选定显示器被拔下或其边界变化，会停止建立新分段并保留先前的录像。远程桌面或虚拟驱动未提供持久设备标识时，使用 Windows 报告的活动设备名、句柄和桌面布局核对；若驱动替换设备后这些值全部相同，插件无法区分。[显示器核对](src/media/recording/display.rs) · [分段录制](src/media/recording.rs)

普通截图以剪贴板、指定文件或钉图为输出。Host 任务结果包含操作类型 `outcome` 和像素宽高 `width`、`height`。截图像素、OCR 正文、二维码和录屏内容留在插件内或用户明确选择的输出位置。[IPC 数据与诊断](src/ipc.rs)

**找回录屏文件。** Host 为插件分配的数据目录下有 `recordings/<会话 UUID>/`。暂停时会封存当前 `segment-*.mkv`，继续录制会新建分段，正常停止后生成 `recording.mp4`。预览中按 `Esc` 或关闭窗口会保留这些文件。若故障提示带有恢复目录链接，点击可打开对应会话。保存成功后插件会清理会话文件，点「丢弃」也会清理。[录制与清理](src/media/recording.rs)

**查取色与识别故障。** 在任务中心的「插件运行日志」按截图的执行 ID 查找。取色复制失败记为 `COLOR_COPY_FAILED`，识别或创建结果窗失败记为 `RECOGNITION_FAILED`。在独立结果窗中，OCR、二维码复制失败分别记为 `OCR_COPY_FAILED`、`QR_COPY_FAILED`，打开网页失败记为 `QR_OPEN_FAILED`。日志只带操作标识及可取得的系统错误码。[编辑器](src/editor.rs) · [独立结果窗](src/views/recognition.rs)

**查长截图故障。** 在任务中心的「插件运行日志」按执行 ID 查找。采集准备完成和预览窗口打开分别记为 `LONG_CAPTURE_STARTED`、`LONG_PREVIEW_READY`。首帧、后续采样、拼接、采集线程和预览打开的失败分别记为 `LONG_FIRST_FRAME_FAILED`、`LONG_SAMPLE_FAILED`、`LONG_STITCH_FAILED`、`LONG_CAPTURE_FAILED`、`LONG_PREVIEW_FAILED`。能取得系统错误码时一并记录。[采集事件](src/live/long.rs)

**查录屏丢弃失败。** 按任务执行 ID 查看插件运行日志。播放器释放文件失败记为 `PREVIEW_RELEASE_FAILED`；清理遇到占用会记录 `MP4_CLEANUP_FAILED`，并指出具体对象，如 `MP4_CLEANUP_PREVIEW_FAILED` 表示预览 MP4。若其他程序占用 MP4 或分段，关闭占用程序后可再次丢弃。若只有空会话目录仍被占用，预览正常关闭，日志记为 `MP4_CLEANUP_DIR_FAILED`。[预览解码](src/media/preview.rs) · [文件清理](src/media/recording.rs)

**查保存失败。** 在任务中心的「插件运行日志」按执行 ID 核对。录屏生成预览文件时记为 `RECORDING_MP4_READY`，打开文件选择器时记为 `SAVE_DIALOG_OPEN`，确认路径后开始导出时记为 `MP4_EXPORT_STARTED`，目标文件写入成功时记为 `MP4_EXPORT_SAVED`。出错时会记录具体步骤与可取得的系统错误码。标注绘制失败会记录 GDI+ 数字状态，如 `GDIPLUS_00000003`。若进程直接退出，Host 会另记实际 Windows 退出码。插件缓存中的 `last-panic.json` 和 `last-ipc-error.json` 分别保留最近一次 Rust panic 和 IPC 故障的脱敏摘要。日志只记录定位需要的阶段、标识和错误类别。[插件诊断](src/diagnostics.rs) · [Host 运行日志](../../crates/host/src/library/diagnostics.rs)

## 用户实机验收

以下步骤由用户在目标 Windows 设备执行。记录 Host 和插件版本、系统版本、显示器排列与缩放、触发入口及观察到的结果，便于定位差异。

| 阶段 | 操作 | 预期结果 |
| --- | --- | --- |
| 首窗前台 | 在两屏分别放置光标，从命令面板、轮盘和快捷键启动截图。第一次直接按 Esc，第二次跨屏拖选并复制。另试等待启动时切到第三个应用。 | 光标所在屏接收 Esc，两屏覆盖层都收起。复制得到的截图中没有命令面板、轮盘或启动提示。等待时切换应用会取消此次交接，焦点留在新应用。系统拒绝激活时任务提示重新呼出，所有截图层关闭。 |
| 工具栏与缩放 | 在窄屏或 150%、200% 缩放下贴近屏幕右下角框选。悬停形状、红叉、绿勾查看提示。选椭圆，点色块换色并绘制，再点当前工具并拖动选区 | 工具栏必要时换行，按钮和色板都在屏内可点。中文提示能区分取消与复制。换色后可见所选色，再点工具恢复调整。第二期起可见原文「二维码」 |
| 安装与授权 | 信任并启用插件，从命令面板、轮盘或快捷键触发。再分别选择「每次确认」和「拒绝」试一次 | 默认直接打开截图遮罩。显式每次确认时可取消或继续，拒绝时不会抓屏 |
| 截图完成后的 Windows 通知 | 在 Windows 允许 LesPortal 显示通知时，保持截图插件的默认反馈设置，分别从命令面板、轮盘和快捷键完成截图。再为截图插件开启「允许此插件发送系统通知」，完成一次截图，关闭开关后再截一次 | 前三次截图均无 Windows 通知，任务中心可查到三次成功记录。开启后完成截图会收到通知，关闭后再次截图恢复静默 |
| 取消截图 | 开启截图插件的桌面通知并选择结果窗口反馈。先在选区内双击、点右键，再按 `Esc`。重新框选后点工具栏红叉 | 双击和右键后仍可继续编辑。按 Esc 或点红叉后直接回桌面，任务中心显示「已取消」，没有取消通知或结果窗口 |
| 框选与标注 | 在 100% 和 150% 两块屏幕间拖选，观察取色镜并按 `Ctrl+C`。依次画矩形、椭圆、箭头、曲线、文字、序号和马赛克。文字用中文输入法，分别以 Enter 提交和 Esc 放弃。拖动手柄后复制或保存 | 尺寸和落点随物理像素变化。色值可粘贴，标注与导出位置一致，实心箭头、文字颜色、序号和马赛克可辨。取消另存可继续编辑 |
| 普通钉图 | 在 100% 的屏幕框选带细节的区域并钉图，拖到 150% 的屏幕，指向一个清晰标记反复缩放，再点击后按 `Esc` | 初始位于原选区，跨屏拖动保持图像物理尺寸，缩放前后同一标记留在光标下，`Esc` 关闭钉图 |
| OCR 与二维码 | 在多行中文截图中添加标注后点文字识别，悬停文本行，选字复制，再点「复制全部」。用倾斜、密集文字核对识别顺序。分别识别普通文本码、反色小码、HTTPS 链接和不含二维码的选区 | OCR 展示冻结原图，悬停高亮对应行框，复制全部按显示顺序换行。二维码结果卡可直接按 `Ctrl+C` 复制全文，网页地址另有「打开链接」。未命中可调整选区重试 |
| 长截图采集 | 框选长文档的正文，记住第一行，进入长截图。先直接点「完成」，再重新框选、逐段滚动，跨过一屏后回滚补足，到底后再滚动几次 | 首次预览只含原选区。逐段滚动时已捕获高度随新增行增长。跨度过大时保留已有长图，回滚接上后能继续。重复画面不重复追加，拼接结果中可找到最初的第一行 |
| 长截图预览 | 在 150% 缩放的副屏框选比预览更宽的内容，生成超过一屏高的长图。查看右侧和底部，点「复制」，取消一次另存，再保存 PNG。另开长图点「钉图」 | 预览可查看四边原始像素。复制后保留窗口和剪贴板内容，取消另存后能继续操作，保存 PNG 的宽高与预览标注一致。钉图初始高度在工作区高度的八成以内 |
| 录屏控制条 | 在同一显示器框选偶数宽高的区域，点击「录屏」后移开鼠标，等待倒计时和计时自行更新。先不暂停，直接点方块停止。再录一次，悬停并点击暂停、继续、停止。可在主屏和不同缩放的副屏上分别操作 | 无需再次点击即可看见倒计时。录制时红点、计时、两个图标始终在同一行。暂停时圆点变黄、计时冻结，继续后计时恢复。两次正常停止均打开可播放、可另存的预览 |
| 跨屏录制与恢复 | 跨屏框选，等待 3、2、1，再录制、暂停、继续、停止。预览中用空格、方向键、逗号、句号、L 和双击视频。取消一次另存，再按 Esc。用另一段专门录制的短片点「丢弃」 | 自动裁到交集最大屏，成片中没有倒计时。预览默认循环，逐帧会暂停，双击可还原。Esc 保留会话目录和录像，丢弃只清理对应短片 |
| 录屏预览丢弃 | 用两段新录制的短片分别验收。第一段在预览自动播放时立即点「丢弃」。第二段先在录制中暂停、继续，再停止录制，在预览中切换倍速、拖动进度、暂停后点「丢弃」 | 两次都直接关闭预览。对应会话中的 MP4 和分段清理完成，其他会话保留。另录一段在预览按 Esc，录像和分段仍在恢复目录 |
| 录屏文件被其他程序占用 | 对一段新录的多分段短片，在对应会话目录打开 PowerShell。预览保持打开，运行 `$previewLock = [System.IO.File]::Open((Resolve-Path .\recording.mp4).Path, 'Open', 'Read', 'Read')`，在预览点「丢弃」。检查会话目录，然后运行 `$previewLock.Dispose()`，关闭该 PowerShell 窗口，再点「丢弃」 | 首次提示占用，MP4 和分段仍在。日志指明预览 MP4 和系统码 32。解除占用后再次丢弃，预览关闭并清理该会话文件 |
| 异常与主题 | 缺少可用硬编的机器上录短片；有条件时在录制中改变显示器连接，或选择只读的另存位置。分别在亮暗色主题下检查标注、结果列表、按钮选中态和键盘焦点 | 支持时回退软件编码。出现采集或保存错误时有清楚反馈，已有录像可以按恢复路径查找。主题下正文、辅助文字、选中项及焦点均可辨 |
| 保存与文件名 | 在录屏预览中点「保存」，取消后再存 MP4。普通截图用保存图标分别存 PNG、JPEG，再从长截图另存 PNG | 普通图与长图默认在系统「图片」下，录像默认在「视频」下，文件名带时间戳。取消返回原窗口，确认后可读取对应格式，任务中心记录保存结果 |
| 取消另存 | 准备一份名为 `已有.mp4` 的副本，在所在目录执行 `Get-FileHash -LiteralPath .\已有.mp4 -Algorithm SHA256` 记录摘要。录制另一段视频，选择该副本并保留覆盖提示，在 Host 任务中心取消。长图另存时改用已有 PNG 副本重复此步骤 | 目标文件摘要相同，任务取消；录像分段留在恢复目录。若目标在取消前已成功替换，录屏任务保留实际保存结果 |
| 升级 | 从上一版或任一较早阶段直接升级到完整版 0.4.9。核对搜索结果、已有绑定、可见工具和历史任务 | 同一动作继续可定位，原有绑定可用。工具按所装阶段显示 |

拼接器另附五个纯像素用例。在项目根目录的 x64 MSVC 开发环境运行 `cargo test -p lesportal-screenshot --locked --offline --target x86_64-pc-windows-msvc live::scroll::tests`，预期五项通过，覆盖最小高度、空白与重复帧、回滚接续和固定或变色的页脚。[用例源码](src/live/scroll.rs)

## 界面组件与维护位置

标准按钮、滑块和输入框来自 GPUI Kit 0.10.0。文字标注和 OCR 文本行使用 `Input`，二维码全文使用支持软换行的 `Textarea`。识别结果和长图预览使用 `lesportal_ui::ScrollContainer`，识别结果、长图结果和视频预览共用项目的标题栏和开窗框架。保存位置由 Windows 原生文件选择器处理。[文字标注输入](src/editor/overlay.rs) · [识别结果输入](src/views/recognition.rs) · [共享滚动容器](../../crates/ui/src/scroll/container.rs) · [共享窗口](../../crates/ui/src/titlebar.rs)

| 插件专用组件 | 需要补足的能力与复用方式 | 维护位置 |
| --- | --- | --- |
| 截图工具栏与色板 | GPUI Kit 按钮提供悬停提示、辅助名称、选中和禁用态。插件组合图标按钮、形状子栏、滑块和六色色板，按可用宽度换行。线描 SVG 沿用 LesTool 的工具图形 | [工具栏组件](src/editor/toolbar.rs) · [图标资源](assets/toolbar) |
| 框选与标注画布 | 多显示器物理坐标、窗口命中、放大取色、尺寸手柄和导出像素合成；GPUI Kit 画布、图像和标准工具按钮配合 Windows 采集 | [画布](src/editor/overlay.rs) · [几何](src/geometry.rs) · [标注](src/annotation.rs) |
| 钉图与 OCR、二维码结果窗 | 钉图需保持物理尺寸、光标处缩放和跨屏定位。OCR 用原图分块、识别行和图框联动。二维码使用可全选的只读文字框和高度随内容变化的结果卡。复用 Kit 图像、输入框、按钮及项目滚动容器 | [钉图](src/views.rs) · [识别结果](src/views/recognition.rs) · [Windows 高度限制](src/native/size_limit.rs) |
| 录屏控制条 | GPUI Kit 窗口组合计时器和带悬停提示的图标按钮。录屏条沿用 LesTool 的暂停和停止图形。Kit 的提示层受窗口边界限制，38 DIP 高的录屏条使用系统提示控件在窗口外显示中文标签。系统支持将提示窗排除在录制画面外时启用标签，按钮本身保留辅助名称。选区外侧的边线由随控制条关闭的原生置顶窗口绘制，可穿透鼠标，录制与暂停时随状态点切换颜色 | [控制条位置](src/live.rs) · [采集边框](src/live/frame.rs) · [录屏](src/live/record.rs) · [录屏按钮提示](src/live/record/toolbar/hints.rs) |
| 长截图采集条与预览 | 采集条组合 GPUI Kit 的状态文字和两个按钮，随文字宽度定位。原生绿色边框可穿透鼠标。预览把原始像素分块显示，双向滚动共用项目的 ScrollContainer 与 Kit 滚动条，底栏使用 Kit 按钮 | [采集条](src/live/long.rs) · [边框](src/live/frame.rs) · [预览与钉图](src/views.rs) · [共享滚动容器](../../crates/ui/src/scroll/container.rs) |
| 录屏播放器与倒计时 | 播放器组合共享窗口、Kit 图像、滑块和文字按钮。选区中央需单独呈现及撤下穿透鼠标的倒计时，复用项目 LayeredBitmap，在正式录制前回收。FFmpeg 负责本地解码 | [播放器](src/live/player.rs) · [播放控件](src/live/player/toolbar.rs) · [倒计时](src/live/record/countdown.rs) |

## 构建与资源来源

在仓库根目录的 Windows x64 MSVC 开发环境执行。先按项目首页准备工具链与配套 Host，再构建插件和 SDK。[从源码构建 Host](../../README.md#从源码构建-host)

~~~bat
cargo build --release --locked --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-screenshot -p lesportal-sdk
python plugins\screenshot\tools\prepare_media.py
python plugins\screenshot\package.py --output target\screenshot-packages\local-01
~~~

首次准备媒体依赖需联网，或预置脚本指定版本与 SHA-256 对应的文件。准备机需要 Python 3.11+、Git、CMake、Visual Studio 2022 x64 C++ 工具链，以及 14.44.35112 的 VC143 可再发行文件。脚本优先复用校验相符的缓存、NuGet 包和 LesTool 模型。在已经备齐资源的离线环境，可直接使用准备好的 `target/screenshot-third-party/package` 运行打包步骤。打包器默认生成四份独立 ZIP。只构建完整版时加 `--stage 4`，构建前三期时加 `--stage 1 --stage 2 --stage 3`。单独构建第一期可跳过媒体准备。重复构建请选择新的输出目录。[资源准备脚本](tools/prepare_media.py) · [分期打包脚本](package.py)

各期均随附工具栏图标的许可 `licenses/Lucide.txt` 和来源说明 `licenses/toolbar-NOTICE.txt`。`media-index.json` 逐项列出未压缩字节数、SHA-256、版本、许可证、来源与分组。第二、三期包含 `recognition` 组，第四期另含 `recording` 组。从第二期起，发布包随附 `licenses/third-party.json`，原始媒体许可与 FFmpeg 构建说明位于 `assets/media/licenses/`。Host 校验清单 `packageFiles` 中每项资源的长度和 SHA-256。Rust 侧继续复用工作区锁定的 GPUI Kit、image、async-channel、tempfile、uuid、url、raw-window-handle 和 Windows 绑定。[插件依赖清单](Cargo.toml) · [工作区锁文件](../../Cargo.lock)

| 运行依赖 | 用途与选择原因 | 维护和许可依据，核对日期为 2026-11-28 |
| --- | --- | --- |
| ZXing-C++ 3.0.2 | 本机读取普通及反色二维码；静态编入二维码工具，沿用前身所用的 ZXing 解码体系，兼容原生插件进程 | Apache-2.0。锁定修复发行 3.0.2；上游于 2026-11-24 发布 3.2.0。[锁定版本](https://github.com/zxing-cpp/zxing-cpp/releases/tag/v3.0.2) · [上游发行](https://github.com/zxing-cpp/zxing-cpp/releases/tag/v3.2.0) |
| PaddleOCR PP-OCRv5 中文移动模型、方向分类与字典，RapidOCR v3.10.0 导出 | 与 LesTool 中文识别模型及字典一致；本地检测文字区域、判断方向、识别和逐行解码 | Apache-2.0。RapidOCR 于 2026-10-08 发布 v3.10.0；准备脚本逐项固定四份资源的 SHA-256。[上游版本](https://github.com/RapidAI/RapidOCR/releases/tag/v3.10.0) · [模型来源](https://www.modelscope.cn/models/RapidAI/RapidOCR) · [模型许可](https://github.com/PaddlePaddle/PaddleOCR/blob/main/LICENSE) |
| Microsoft ONNX Runtime 1.29.0 CPU x64 | 运行前身使用的 ONNX 模型，识别时按需创建进程。无需用户安装 Python、.NET、GPU 驱动组件或推理服务 | 微软官方包，MIT，另附上游第三方声明。NuGet 登记的本版本发布日期为 2026-08-12。[官方包](https://www.nuget.org/packages/Microsoft.ML.OnnxRuntime/1.29.0) |
| Microsoft Visual C++ Runtime 14.44.35112 | ONNX Runtime 在干净 Windows 系统上的动态链接依赖，随识别资源分发其所需的四个 x64 运行库 | 微软 VS 2022 VC143 可再发行组件，使用微软运行库许可证。脚本按该版本逐文件校验。[可再发行清单](https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution) · [许可](https://visualstudio.microsoft.com/license-terms/vs2022-cruntime/) |
| FFmpeg 9.0.2，Gyan Windows x64 essentials 构建 | 区域采集、H.264 硬编与软件回退、分段合并和预览解码。锁定与 LesTool 相同的可执行文件，插件按绝对路径启动 | Gyan 将该构建标为 GPLv3，保留 9.0.2 归档及 SHA-256；站点于 2026-11-20 发布 9.1。随包上游 README 记录源码提交、构建选项及外部库版本。[Windows 构建与维护](https://www.gyan.dev/ffmpeg/builds/) · [对应 FFmpeg 源码](https://github.com/FFmpeg/FFmpeg/commit/946fcce07b) |

### 录屏组件的对应源码

截图 0.4.7 完整版使用 Gyan 的 `ffmpeg-9.0.2-essentials_build.zip`。原始 ZIP 的 SHA-256 为 `60f467265b1e312373dbcd92200c2618a74850f98d3d078e94296bb3fa2047ba`。插件中的 `assets/media/ffmpeg.exe` 为 105423872 字节，SHA-256 为 `3256173f3f8bffd7df12227c68adf68025edb1832273a9530688a7bb1ed8edec`。[上游发行档](https://github.com/GyanD/codexffmpeg/releases/tag/9.0.2)

上游 README 指向 FFmpeg 主仓库修订 `946fcce07b6dcd0331c8cc609192aeff5e1924f8`。这份静态构建还包含 x264 等外部库。准备公开分发时，请将每个实际使用的源码版本、补丁和构建脚本与该可执行文件对应，并在 Release 附件中注明源码获取位置。上游维护者要求索取这份构建材料时使用项目正式邮箱，并附应用与项目组织链接。[FFmpeg 源码快照](https://github.com/FFmpeg/FFmpeg/tree/946fcce07b6dcd0331c8cc609192aeff5e1924f8) · [该构建的源码申请说明](https://github.com/GyanD/codexffmpeg/issues/260) · [FFmpeg 发行许可说明](https://ffmpeg.org/legal.html)
