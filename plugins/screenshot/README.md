# LesPortal 截图插件

在 Windows 10/11 x64 上运行「截图（框选）」，可以冻结当前桌面，选择一个窗口或拖出区域，然后标注、复制、保存或钉在桌面。完整版还支持离线中文 OCR、二维码、滚动长截图和区域录屏。命令面板、鼠标轮盘与用户绑定的快捷键共用一个动作 `screenshot.region`。插件 ID 为 `org.lesportal.screenshot`。[插件清单](package/manifest.json)

## 安装与升级

| 发行包版本 | 可用功能 |
| --- | --- |
| 0.1.1 | 框选、窗口识别、取色、七种标注、复制、另存 PNG/JPEG、钉图 |
| 0.2.1 | 包含第一期功能，增加离线 OCR 和二维码 |
| 0.3.1 | 包含第二期功能，增加手动滚动长截图 |
| 0.4.1 | 包含第三期功能，增加区域录屏、预览和 MP4 另存 |

1. 使用支持 `desktop.interaction` 和受管资源清单的新版 LesPortal Host。日常使用可直接选择 `LesPortal-Screenshot-0.4.1-win-x64.zip`。各阶段均可单独安装，完整版已带齐运行所需的识别模型、字典和媒体工具。
2. 打开「插件库 → 导入 ZIP」，核对名称、来源、受管内容 SHA-256 和声明权限 `screen.capture`。选择「信任此来源，安装并启用」。若选择「仅安装」，可稍后在插件库启用。
3. 在命令面板搜索「截图（框选）」。按默认的高风险动作策略，选「确认执行一次」后才会冻结桌面。取消授权时应停留在原桌面。需要快捷键或轮盘入口时，在 Host 对该动作进行绑定。
4. 已安装 0.4.0 的用户可在插件库使用完整版 0.4.1 升级。安装前三期的用户可选择同一期的补丁包领取新版图标，也可以直接升级到完整版。先关闭正在编辑的截图，处理或保留正在录制的内容。四期沿用同一插件 ID、动作 ID 和契约版本。新包的内容指纹不同，按 Host 当次提示核对信任和动作授权。[Host 运行手册](../../RUNBOOK.md) · [打包入口](package.py)

## 使用

**框选。** 单击目标窗口可选中整窗，拖动左键可框选区域。框选前，放大镜显示光标下的颜色，按 `Ctrl+C` 复制 `#RRGGBB`。松开鼠标后出现工具栏，悬停按钮可查看中文提示。默认可以拖动选区或边角手柄，也可以用方向键移动 1 个物理像素。[选区与按键](src/editor.rs)

**标注。** 点击最左侧的组合形状图标，在展开的第二行选矩形或椭圆。首次默认矩形，本次截图内再次进入会恢复上次形状。主栏还可选箭头、画笔、文字、序号和马赛克。文字先在输入框填写，再单击选区放置。粗细默认 4 px，可调 2–10 px。支持换色的工具可点当前色块，展开红、黄、绿、蓝、黑、白六色。再次点击当前工具即可回到选区调整，已有标注保留。`Ctrl+Z` 撤销，`Ctrl+Y` 或 `Ctrl+Shift+Z` 重做。`Esc` 依次退出输入、笔画或工具，最后取消截图。[工具栏](src/editor/toolbar.rs)

**复制、另存与钉图。** 工具栏右端依次为图钉、保存到文件、红叉和绿勾。绿勾「确认并复制」或画布上的 `Enter` 会把带标注的图片复制到剪贴板。红叉「取消」结束本次截图。向下箭头落入托盘的图标用于另存 PNG 或 JPEG，取消保存对话框可回到原选区。点击图钉可将图片按原始物理尺寸置顶，拖动可移动，滚轮以指针处为中心缩放，聚焦后按 `Esc` 关闭。[图像输出](src/native.rs) · [钉图窗口](src/views.rs)

**文字和二维码。** 工具栏中间的扫描框图标用于文字识别，旁边的「二维码」是文字按钮。两项都读取冻结时的选区原图。OCR 在本机运行，结果窗显示原图和文本行。单击某一行可在图中标出对应区域，支持逐行复制及「复制全部文字」。二维码命中后可复制内容，合法 HTTP(S) 地址另有「打开链接」按钮，点击后交由系统浏览器打开。未识别到码时，可调整原选区重试。[识别与结果窗](src/views.rs)

**长截图。** 选中至少 32 × 64 物理像素的滚动内容，点击「长截图」，将光标置于内容区并向下滚动。控制条显示已拼接高度和缩略图。出现「滚动跨度过大」时，往回滚至与上一帧有内容重叠，再小步向下滚动；连续无新增内容时会提示可能到底。点击「完成长图」后可复制、保存 PNG、钉图或丢弃。拼接像素缓存达到 512 MiB 会提示保存已有内容。[长截图控制条](src/live/long.rs) · [滚动观察与拼接](src/live/scroll.rs)

**录屏。** 选择至少 32 × 32 物理像素的区域。跨屏选区使用相交面积最大的显示器，宽高向下取偶数；裁切改变选区时需确认实际尺寸。倒计时后录制 30 fps 的 H.264 无声视频，控制条可暂停、继续、停止并预览。预览支持拖动进度、前后 5 秒、逐帧、倍速及循环，连续播放按 15 fps 解码，逐帧定位按录制帧率。点击「另存 MP4」存到选定位置。[录屏控制条](src/live/record.rs) · [播放器](src/live/player.rs)

**录制文件恢复。** 暂停会封存当前 `segment-*.mkv`，继续会创建新片段，完成后合并为 `recording.mp4`。会话目录位于 Host 分配的插件标准数据目录 `<LESPORTAL_PLUGIN_DATA_DIR>\recordings\<会话 UUID>`，从预览或故障提示里点击「打开恢复目录」即可定位。「关闭并保留」、合并失败及另存失败时可取回已有片段；预览中另存成功或明确确认丢弃后，插件才清理相应会话文件。意外断电时，当前分段可恢复的范围取决于已写入磁盘的数据。卸载时若仍需原始录像，先另存或选择保留插件数据。[录制与文件清理](src/media/recording.rs)

普通截图以剪贴板、指定文件或钉图为输出。Host 任务结果包含操作类型 `outcome` 和像素宽高 `width`、`height`。截图像素、OCR 正文、二维码和录屏内容留在插件内或用户明确选择的输出位置。[IPC 数据与诊断](src/ipc.rs)

## 用户实机验收

以下步骤由用户在目标 Windows 设备执行。记录 Host 和插件版本、系统版本、显示器排列与缩放、触发入口及观察到的结果，便于定位差异。

| 阶段 | 操作 | 预期结果 |
| --- | --- | --- |
| 工具栏与缩放 | 在窄屏或 150%、200% 缩放下贴近屏幕右下角框选。悬停形状、红叉、绿勾查看提示。选椭圆，点色块换色并绘制，再点当前工具并拖动选区 | 工具栏必要时换行，按钮和色板都在屏内可点。中文提示能区分取消与复制。换色后可见所选色，再点工具恢复调整。第二期起可见原文「二维码」 |
| 安装与授权 | 在空插件库导入任一阶段 ZIP，分别尝试仅安装、启用、取消一次授权、确认一次；再分别从命令面板和绑定的轮盘触发 | 启用后才可执行。拒绝或取消不抓屏。确认后出现一次截图遮罩；最终图片没有混入触发入口或授权面板 |
| 0.1.1 | 在两台不同比例显示器之间跨屏拉选，副屏可放在主屏左侧；移选区、调边角、画箭头并覆盖一块马赛克，撤销重做后粘贴，再另存 PNG/JPEG | 跨屏边界、导出尺寸、标注位置与选区一致。取消另存后可继续编辑。钉图可跨屏拖动、缩放，关闭后可再次发起截图 |
| 0.2.1 | 断网截取多行中文，在其中一行画框后运行 OCR。分别识别文字码、反色二维码、HTTP(S) 码以及未完整框住的码 | OCR 行与原图相符，点击定位和复制可用。二维码显示实际内容，链接按点击打开。未命中时保留选区 |
| 0.3.1 | 在长文档上分段向下滚动，重复一帧，故意跨过一大段后回滚补足，最后复制、保存或钉长图 | 缩略图随新增内容增长，重复内容不重复拼入，断层有提示；预览和输出的正文顺序与页面一致 |
| 0.4.1 | 先跨屏发起录制确认裁切，再录制、暂停、继续、停止。对照预览与另存 MP4；另开一次录制，在预览中取消另存，再选「关闭并保留」 | 录制范围正确，暂停间隙不计入成片，播放器与 MP4 时长相符。取消文件选择保留预览；关闭并保留后可从恢复目录取回片段 |
| 异常与主题 | 缺少可用硬编的机器上录短片；有条件时在录制中改变显示器连接，或选择只读的另存位置。分别在亮暗色主题下检查标注、结果列表、按钮选中态和键盘焦点 | 支持时回退软件编码。出现采集或保存错误时有清楚反馈，已有录像可以按恢复路径查找。主题下正文、辅助文字、选中项及焦点均可辨 |
| 取消另存 | 准备一份名为 `已有.mp4` 的副本，在所在目录执行 `Get-FileHash -LiteralPath .\已有.mp4 -Algorithm SHA256` 记录摘要。录制另一段视频，在另存对话框打开时由 Host 任务中心取消，再确认选择该副本。长图另存时改用已有 PNG 副本重复此步骤 | 目标文件摘要相同，任务取消；录像分段留在恢复目录。若目标在取消前已成功替换，录屏任务保留实际保存结果 |
| 升级 | 从任一已安装的 0.x.0 升级到同一期 0.x.1，或从较早阶段直接升级到 0.4.1。核对搜索结果、已有绑定、可见工具和历史任务 | 同一动作继续可定位，原有绑定可用；工具栏呈现新版图标，工具按所装阶段显示 |

## 界面组件与维护位置

标准按钮和滑块来自 GPUI Kit 0.10.0，文字标注使用共享输入框，结果列表和长图预览使用 `lesportal_ui::ScrollContainer`。识别结果、长图结果和视频预览使用共享开窗框架。保存位置由 Windows 原生文件选择器处理。[共享输入框](../../crates/ui/src/input.rs) · [共享滚动容器](../../crates/ui/src/scroll/container.rs) · [共享窗口](../../crates/ui/src/titlebar.rs)

| 插件专用组件 | 需要补足的能力与复用方式 | 维护位置 |
| --- | --- | --- |
| 截图工具栏与色板 | GPUI Kit 按钮提供悬停提示、辅助名称、选中和禁用态。插件组合图标按钮、形状子栏、滑块和六色色板，按可用宽度换行。线描 SVG 沿用 LesTool 的工具图形 | [工具栏组件](src/editor/toolbar.rs) · [图标资源](assets/toolbar) |
| 框选与标注画布 | 多显示器物理坐标、窗口命中、放大取色、尺寸手柄和导出像素合成；GPUI Kit 画布、图像和标准工具按钮配合 Windows 采集 | [画布](src/editor/overlay.rs) · [几何](src/geometry.rs) · [标注](src/annotation.rs) |
| 钉图与识别对照窗 | 钉图需要置顶、跨屏定位和指针锚定缩放；OCR 需要文本行与原图定位框联动。复用 Kit 图像、按钮及共享滚动容器 | [钉图、OCR 和二维码结果](src/views.rs) |
| 长图与录屏控制条 | 普通工具栏没有采集边框、滚动拼接、录屏倒计时或暂停状态。插件将 Kit 窗口、图像和按钮与原生窗口定位组合 | [边框与控制条位置](src/live.rs) · [长截图](src/live/long.rs) · [录屏](src/live/record.rs) |
| 录屏播放器 | 需要连续视频解码、逐帧定位和保留原片段；复用共享窗口、Kit 图像、Slider 和按钮，由 FFmpeg 提供本地解码 | [播放器](src/live/player.rs) · [帧解码](src/media/preview.rs) |

## 构建与资源来源

在仓库根目录的 Windows x64 MSVC 开发环境执行。Rust 工具链与 SDK 版本见 [RUNBOOK.md](../../RUNBOOK.md)。下列命令只构建插件和 SDK；安装时配用本次支持截图交互及资源校验的 Host。

~~~bat
cargo build --release --locked --offline --target x86_64-pc-windows-msvc --target-dir target\m4-build\cargo -p lesportal-screenshot -p lesportal-sdk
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
