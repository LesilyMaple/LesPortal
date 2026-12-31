# 独立窗口与控件

只需呈现文字、文件或简单设置时，可让 Host 显示[动作结果](actions.md)或按[清单](manifest.md)生成设置项。需要持续编辑、预览或选取内容时，用 `lesportal-sdk new window org.example.tool <新目录>` 生成独立 GPUI 窗口。命令面板只触发动作。第三方插件不能向面板或 Host 主窗口注入任意视图。

## 正式稳定基线

从 2026-12-18 起，LesPortal 的五种模板统一执行 UI001～UI020 和十层检查。即使插件没有窗口，也须保留工程内的检查器、构建配置及[打包校验](packaging.md#核对编译回执)。

新增、修改和评审窗口、弹窗或浮层时，先按[视觉设计与交互决策原则](#视觉设计与交互决策原则)核对任务和操作路径，再按[组件用途](#选择共享组件)选择入口，使用随包的 `lesportal_ui::design` 控件和令牌。页面负责内容、状态和事件。缺少能力时，记录需要的行为和已有控件的限制，向上游反馈。不要修改随包组件或审批文件，也不要用局部样式、宏、生成代码或自绘绕过约束。交付前完成[源码检查](#检查插件源码)，按[窗口验收步骤](#由用户在-host-验收)核对实际交互。

## 视觉设计与交互决策原则

- 先明确入口、操作对象和预期结果。突出对象和常用操作，用位置、字重和字号区分主次，辅助文字保持可读。
- 同类内容按相同顺序排列和对齐，操作反馈保持一致。使用共享间距，组内标签、字段和提示靠近，不同组之间多留间距。边界或状态已清楚时，不再叠加边框、图标或动效。
- 参考同类窗口和 Windows 操作习惯，比较完成任务所需的步骤、误操作风险和出错后要重做的步骤。减少重复输入和不必要的跳转，保留授权、风险确认和取消路径。同行的详情、开关和菜单按[列表与状态](#列表与状态)各自响应。
- 做视觉精度检查时，用同一任务、数据、窗口大小、主题和文字倍率比较方案。分别检查第一眼能否认出对象和关键状态、调整留白后是否多了滚动、去掉装饰线后是否仍能分组。保留可读的说明、点击范围和焦点轮廓，失败时能找到恢复入口。
- 动效应说明反馈、位置或状态变化。悬停可在原位过渡，键盘焦点立即显示。搜索结果就绪即显示并可选择，避免逐行延迟。拖拽预览跟随指针，展开和收起时让用户看清内容归属。
- 入场和退场分别按需使用。连续切换只跟随最新有效目标，取消后不补播旧动画，不让旧回调恢复焦点或重复提交。系统减少动画时直接呈现最终状态，保留进度、错误和提示阅读时间。
- 源码检查通过后，实际观感、点击范围和焦点仍需[在 Host 中验收](#由用户在-host-验收)。

### 窗口交互与布局

- 启用失焦关闭的临时窗口在激活完成后才响应整窗失焦。置顶或窗口内切换控件时不自动关闭。前台交接期间由交接流程处理取消和收尾。
- 焦点控件和输入法优先处理按键。长按打开、复制、切换状态等快捷键只执行一次，方向导航等连续操作可连发。
- 导航或内容标题已标明当前页时省去重复标题。导航收起后若页名消失，在已有标题区补上。
- 主内容和详情可分开浏览时，宽窗左右分栏，窄窗上下排列，高度也不足时用「详情」与「返回」切换，保留选择和浏览位置。
- 批量操作前说明作用于筛选结果、全部已选项还是全部符合条件的项目。包含筛选外项目时明确提示，数量可确定时列出总数和筛选外数量。
- 整页编辑在返回、跳转或关闭时统一检查草稿。会丢失未保存内容时，允许继续编辑，明确放弃或保存成功后才离开。

## 从窗口模板改起

以下路径相对于生成的工程。模板自带 `crates/ui` 和 `crates/protocol` 源码。`plugin/Cargo.toml` 与共享库都使用下面的依赖声明，配套的 `Cargo.lock` 锁定 GPUI Fast 0.1.24。请保留这三个特性和关闭默认特性的配置，UI013 会核对它们。无需再直接添加 GPUI 或 Fast 依赖。

```toml
gpui-kit = { version = "=1.0.0", default-features = false, features = ["gpui-fast", "component", "assets"] }
```

| 位置 | 开发时要做的事 |
| --- | --- |
| `plugin/package/manifest.json` | 保留 `actions`、`windows` 角色和 `actions.invoke`、`windows.open` 特性。同步公开动作、窗口 ID、中文标题及交接映射。删掉不用的示例动作和关联权限，如选区及应用名读取 |
| `plugin/src/session.rs` | 由 IPC 线程握手、接收动作并向 UI 发出 `OpenRequest`。改名时一并修改 `open-window` 的协商和路由，以及 `ForegroundReady` 中写死的窗口 ID `example`。移除示例的故障注入分支 |
| `plugin/src/window.rs` | 在 `ExampleWindow` 中实现视图，按需传递动作参数。更换实际窗口标题和初始尺寸。保留 `serve` 中的异步接收循环和 `open` 的超时处理，把阻塞工作放在 UI 线程外 |
| `crates/ui/src/lib.rs` | 查看共享控件与开窗接口。业务视图放在 `plugin/src`，避免修改 SDK 底座 |

普通窗口模板有自己的会话循环，未附带 `sdk/runtime`。添加 `runtime` 字段会进入示例的 `runtime_loop.rs` 分支，原来的开窗分派不会执行。需要窗口和后台同时工作时，先在同一会话循环中实现开窗、心跳、启停、取消与停止处理，再声明相应特性。参见[生命周期](lifecycle.md)和[平台能力](capabilities.md)。

窗口工程保留随附的 `crates/ui` 和 `.cargo/lesportal-ui.sha256`。编译时核对文件清单和内容，SDK 检查及打包时还会对照内置原件。包括主题和令牌在内的共享库变更应在上游完成，再更新 SDK。无需编辑本地摘要。

### 异步开窗

Windows 上的 `lesportal_ui::CapturePopupMask` 供截图浮层在系统遮蔽不可用时临时隐藏绘制区域。`install` 只适用于本线程新建、仍隐藏且没有自定义区域的截图窗口。整组首帧画完、核对窗口和任务归属后才调用 `reveal`。两个调用都需先释放 GPUI 借用。放弃准备时销毁新窗口，丢弃遮蔽对象不会自动显示窗口。

UI012 在构建时检查布局相关调用。保留 `pointer_window_options` 同时确定的屏幕和窗口边界。指定屏幕时，`WindowBounds::centered` 也要传入该屏幕。不要拿着 GPUI 窗口借用调用原生定位函数来改变尺寸或位置，也不要在 `render` 中同步调整窗口大小。使用 `design::sized_icon` 和尺寸令牌控制图标大小，避免直接对 Kit 图标调用 `small`、`xsmall` 或 `large`。局部视图不能改写窗口 rem。

Windows 窗口跟随指针屏幕时，在创建前用 `lesportal_ui::pointer_window_options(size, placement, cx)` 取得 `WindowOptions`，按需设置焦点、可见性和最小尺寸。`PointerPlacement::Center` 按工作区居中，`UpperSixth` 在上方预留工作区高度的六分之一并限制在工作区内。`MainWindow` 用于主程序。只需屏幕 ID 时用 `pointer_display()`。已知的来源、输入和列表在构造视图时填入，前台交接与执行仍在请求核验后进行。

重复出现的列表时间可使用 `design::metadata_caption(label, scale, highlighted, cx)`。悬停或选中时传入 `true` 恢复常规辅助色。该入口保留说明文字的字号和行高，关键状态或错误信息应使用相应的反馈组件。

带序号的多选列表用 `design::order_badge_width(total, scale)` 预留列宽，绘制 `design::order_badge` 时传入相同的总数和文字比例。`total` 应覆盖可能显示的最大序号，包括筛选外的选项。

`lesportal_ui::open_window`、`open_window_with_caption` 和 `open_floating_window` 返回 `Task<Result<(AnyWindowHandle, Entity<V>)>>`。窗口创建完成后才能取得句柄和视图。丢弃未完成的任务会取消开窗。

1. 在 `plugin/src/window.rs` 的 `open` 中先检查请求是否过期。在 `cx.update(|cx| { … })` 内创建窗口选项并返回开窗任务。构造视图的回调需要满足 `'static`，用 `move` 传入自有数据或克隆的句柄。
2. 在 `cx.update` 返回后用 `opening.await` 取得结果。沿用模板接收循环里的 `open(request, cx).await`，让连续请求按顺序创建窗口。若业务只允许一个窗口，下一次请求先检查已保存的句柄能否复用。
3. 创建失败时向会话回报 `WINDOW_OPEN_FAILED`。成功后再次检查请求，已取消或超时就用 `window.remove_window()` 收回这次创建的窗口。普通调用在下一帧确认打开，协商了[前台交接](#插件窗口前台交接)的调用要等 Host 确认激活。

## 检查插件源码

五种模板共用以下检查。无窗口插件也要保留检查入口，以便后续增加窗口或引用本地包时继续生效。

| 阶段 | 具体检查 |
| --- | --- |
| 创建工程和检查源码 | 在生成的工程根目录，使用[快速开始](quickstart.md)中的 `$sdk` 运行 `& $sdk ui-check .`。也可传入独立 Rust 包目录。静态检查会读取未引用的文件、条件编译分支、自定义 Cargo 目标及本地依赖。无需编译或执行插件 |
| 编译 | 使用[准备好的编译检查器](quickstart.md#准备-ui-编译检查器)运行 Cargo。Rust 编译器展开宏、解析名称和类型后，检查器在高层中间表示（HIR）中核对实际调用的组件与样式接口。通过别名、跨模块转发、过程宏生成的调用同样受检。这个阶段只看本次编译启用的代码，实际发布的目标和特性组合都要分别构建 |
| 打包 | `check` 从清单位置定位工程，只有清单时可单独校验清单及资源。`package` 还会检查 EXE 所在位置和[编译回执](packaging.md#核对编译回执)，必须找到检查通过且与回执匹配的源码包。优先用原始 `plugin/package/manifest.json` 和工程 `target` 下的 EXE |

### 选择共享入口

在 `plugin` 中通过 `lesportal_ui::design` 调用 `checkbox`、`switch`、`radio_group`、`radio`、`tab_bar`、`tab`、`link`、`menu_item`、`tooltip`、`progress`、`empty`、`empty_content` 和 `dialog_heading`。页面传入内容、状态和回调。字体、字重、边线、动效和全局主题由共享层管理。测量窗口文字时通过 `design::window_text_width` 或 `design::wrapped_text_height` 取得尺寸。

支持按比例排版的弹窗可用 `design::DialogReveal::sample(id, window, cx).zoom()`。整体缩放采用 `EaseInOut`，每帧只取样一次，用同一份 `DialogZoom` 的 `factor()` 计算外框尺寸，用 `column()`、`group()`、`form_row()`、`tab()` 和 `text()` 同步排版。`DialogReveal::progress()` 沿用裁剪展开的曲线，请勿用它推算缩放比例。传给 `text()` 的系统文字倍率保持原值。透明首帧可显式传入 `design::DialogZoom::MEASURE`，在 `measuring()` 为真时记录实际换行、行位置和按钮尺寸。动画结束后使用 `design::DialogZoom::FULL` 并释放测量数据。减少动效时直接使用 `FULL`。

普通无图标的 Medium 按钮可在动画期间用 `zoom.button_label(button, label)` 同步缩放文字。先把按钮宽高设为首帧实测值乘以 `zoom.factor()`，传入的按钮保留原有变体和行为，标签只传一次。缺少测量结果时沿用 Kit 的 `label()`。

迁移旧代码时，输入框的外框使用 `Input::frame`，不再通过 Kit 的 `Sizable` 自定尺寸。`panel_content` 的行高传入 `panel_row_height(scale)`。插件图标底色选用 `design::PluginBrand`。轮盘预览使用 `IconView::wheel_preview`，通用的 `IconView::sized` 已改为内部方法。

### 绘制和动态取值

- UI016 检查底层绘制和图像加载。图标使用 `lesportal_ui::kit_icon` 或共享动作图标组件，应用图标交给 `design::app_icon`。页面不直接使用 `canvas`、GPUI 绘制方法或原生 GDI 创建控件。会加载图片的富文本、图标解析器、缓存和自定义外部绘制函数也受检查。需要新绘制能力时在上游共享库增加专用入口。
- UI017 检查实际令牌类型和动态参数的来源。配置只选择语义角色，不能反序列化、强制转换或通过自定义构造器生成令牌。跨模块函数保留令牌类型，不得通过别名、可变引用或嵌套字段改写令牌。文字缩放取系统值。截图内容的像素和表单控件外观分别处理。
- `design::list_row` 和 `design::inset_row` 返回 `design::ListRow`。用组件预设选择行用途，内容和事件通过行接口传入。`split_list` 使用 `SplitContent` 组合详情与独立操作区。相邻行间距为零时用 `split_list_segment`，传入 `ListSegment { first, last }` 标出连续列表的首尾行。每个滚动项分别保留详情和控件之间的间隔。独立操作卡前后分组。`panel_option` 接收系统文字缩放值和禁用状态。禁用行拦截交互，异步动作执行前仍需核对业务状态。
- UI018 在构建时核对共享尺寸与状态规则。窗口运行时核对共享组件传入的缩放、排版与列表样式。开发或 CI 中出现违规会阻断，正式运行时按共享规则回退，诊断只含固定代码。

### 运行时布局诊断

共享窗口还会检查实际 rem、Windows 标题栏控件和图标尺寸、固定单行输入框和虚拟列表行高。布局跳变只记线索，不中断动作。每个进程每个固定码最多报告一次。

独立窗口需要将线索写入 Host 时，在正常会话就绪并协商 `diagnostics.events` 后，由现有会话线程在处理业务消息时用 `lesportal_ui::design::take_ui_diagnostic()` 逐条取出，直到返回 `None`。将返回的大写代码原样作为 `Diagnostic` 的 `code`，级别用 `warn`，`execution_id` 留空。升级探测时不发送。不要从渲染线程写管道、追加用户输入或把线索作为执行失败。

### 依赖和生成代码

- 保留根目录 `Cargo.toml` 的 `[workspace.metadata.lesportal]`、`ui-check = 1` 和 `crates/ui-lint` 成员。新增本地业务包时，在 `workspace.members` 中逐个登记。参照 `plugin/Cargo.toml` 设置 `package.build` 和 `[build-dependencies]`，按目录深度调整相对路径。
- 普通业务依赖可来自 crates.io。UI013 会检查改名、目标平台、开发及构建依赖，并按锁文件核对直接与传递依赖的来源、版本和校验和。新增依赖需要本机 Cargo 元数据时，构建阶段会继续核查。新增 UI 库、过程宏、构建脚本需要先由 SDK 维护方审核。不要自行改动依赖快照、替换依赖来源或添加本地过程宏。
- 业务包沿用模板的检查脚本，不能另加 `build.rs` 生成控件或样式。共享层的主题和语言资源由登记的生成器读取。构建时校验生成文件内容，编译时核对实际 `OUT_DIR` 中的全部文件和指纹。额外生成的文件、被改写的生成文件或指向目录外的动态引用都会中止构建。

### 升级已有工程

1. 用新版 SDK 在独立的新目录生成同类模板。迁入原插件的业务代码、清单、资源和必要依赖，保留原插件 ID。沿用新模板的 `crates/ui-lint`（含 `driver`）、`.cargo/config.toml`、`rust-toolchain.toml`、工作区配置、锁文件、各包构建入口和 `crates/protocol`。无窗口模板保留 `sdk/runtime`。窗口模板保留 [Kit 配置](#从窗口模板改起)、`crates/ui` 和 `.cargo/lesportal-ui.sha256`，对照新模板调整[异步开窗](#异步开窗)。
2. 在迁移后的工程根目录运行 `& $sdk verify-workspace .`。成功时输出 `lesportal-ui-lint-current-v1`，表明检查器与受控编译配置匹配当前 SDK。再运行 `& $sdk ui-check .`，按报错位置修复业务源码和依赖声明。
3. 重新[准备 UI 编译检查器](quickstart.md#准备-ui-编译检查器)，构建 Release 并保留本工程的锁文件。旧回执不能用于新规则。运行 `& $sdk verify-artifact . $exe` 后重新打包。窗口显示、焦点与交互仍需在 Host 中验收。

## 选择共享组件

保留模板的 `gpui_kit::init`、中文区域设置和 `lesportal_ui::when_appearance_ready`。将 Host 提供的 `LESPORTAL_APPEARANCE_FILE` 作为可选路径传入，等外观就绪再开窗。插件只读取偏好，窗口实际呈现由共享组件处理。

从 R12 迁移时，原有 `list_button` 与 `option_button` 调用在末尾补传当前 `cx`，用于读取当前主题的选中、按下和悬停色。旧代码若向卡片或图标传入原始颜色、向控件传入像素值，请改用下方对应的令牌。

共享库也执行 UI 检查。UI011 要求复用设计令牌或当前主题，局部常量、计算式、混色与固定样式简写都受检。UI012 限制直接构造底层控件、改写交互状态和底层样式的函数。插件通过 `lesportal_ui` 引用共享组件，禁止用 `#[path]` 或 `include!` 跨包引入共享库源码。

引入 `use lesportal_ui::design;`。控件会按参数类型检查令牌。尺寸用 `SizeToken`，间距用 `SpacingToken`，圆角用 `RadiusToken`。例如 `design::input(&state)` 已选好表单尺寸和圆角。紧凑工具列需要调整输入框时可用 `.frame(design::COMPACT_HEIGHT, design::CONTROL_RADIUS)`。计算视口可用宽度时再用 `design::SCROLL_GUTTER.pixels()` 读取测量值。

`TypographyToken` 同时指定字号与行高，默认正文用 `design::body(label, scale)`，需要与属性值对齐的标签用 `design::text(label, design::TYPE_PROPERTY_LABEL, scale)`。颜色使用按当前窗口解析的 `ColorToken`。禁用、悬停等状态的透明度由组件使用 `OpacityToken` 控制，业务页面只设置组件状态。用户选择的图标颜色和批注色通过各自的内容接口传递。

| 用途 | 生成工程中的实现来源 |
| --- | --- |
| 标准窗口 | `lesportal_ui::open_window` 提供标题栏、材质和边框。操作系统标题固定、页面标题变化时用 `open_window_with_caption`。Windows 标题栏的最小化、最大化或还原、关闭图标固定为 14 DIP。Windows 窗框的 10 DIP 圆角与关闭按钮高亮同心，由 `crates/ui/src/titlebar.rs` 统一处理，内容区无需再裁圆角 |
| 临时窗口 | Windows 上用于短时查看或操作的浮窗不显示独立标题栏。用 `open_floating_window` 配合 `floating_header`，保留可拖动区域、键盘关闭及可见退出入口。按钮、输入框和可选文字与拖动区域分开 |
| Windows [桌面短提示](#桌面短提示) | `lesportal_ui::TransientHint` 在目标屏幕显示一行状态文字，自动消失，不抢焦点，鼠标穿透。可交互的内容放在原窗口或交互浮窗中 |
| 表单 | `lesportal_ui::design::input(&state)` 或 `design::textarea(&state)` 分别配合 Kit 的 `InputState`、`TextareaState`，给输入框设置 `aria_label`。紧凑搜索框用 `design::compact_input(&state, CompactControlSize::new(scale))`，与相邻紧凑按钮共用尺寸。搜索框可用 `.prefix(Icon::new(IconName::Search))` 将放大镜放在输入内容前，保留清空按钮和焦点轮廓。独立窗口按钮用 `lesportal_ui::design::window_button`，沿用 Kit 的 Tab 聚焦。主窗口及其内嵌页面的常规按钮由 Host 使用 `main_window_button`，紧凑按钮沿用 `MAIN_CONTROL_RADIUS` |
| 分组、列表、长文 | 分别用 `ReadingSurface::Group`、`List`、`Text`。例如 `design::ColorToken::reading(lesportal_ui::ReadingSurface::Text, window, cx)` 按当前窗口实际材质计算底色，包含实色回退。见 `crates/ui/src/surface.rs` |
| 窗口内容 | `design::compact_page()` 提供紧凑外边距。字段组用 `group()`，单行用 `inline_row()`，可换行的操作区和筛选区用 `actions()` 和 `filters()`，按窗口材质绘制的卡片用 `group_card(window, cx)` |
| 滑块 | 用 Kit 的 `SliderState` 保存数值，`design::slider(&state, "播放进度")` 接收无障碍标签。音量控制用 `design::level_slider(&state, "音量", enabled, muted, cx)`，组件按静音和启用状态选择轨道色 |
| 文字与复合控件 | `section_title`、`field_label`、`paragraph`、`muted`、`error` 统一文字层级。带说明的开关用 `switch_row`，工具按钮用 `tool_button` 或 `icon_button`，键帽用 `keycap`，折叠标题用 `disclosure`。代码片段用 `code_text(value, scale)`，将 `design::code_block(id, text, design::CODE_PREVIEW_HEIGHT, cx)` 返回的视口交给 `ScrollContainer::vertical` |
| 卡片与表单 | `design::card(design::ColorToken::clear(cx), design::ColorToken::outline(cx))` 负责卡片边框、圆角和内容留白。`field()` 组合标签与输入，`form_row()` 横排说明和独立控件，窄窗按内容改为上下排列 |
| 交互列表 | 引入 `use lesportal_ui::design;`，在外层使用 `.map(design::inset_list)`。普通可用条目从 `design::inset_row(id, cx)` 开始。可选或忙碌的行使用 `design::list_row(id, selected, disabled, cx)`，调用方仍需拦截禁用时的业务事件。整行勾选用 `design::check_surface(id, checked, disabled, design::CheckLayout::Standard, cx)`。带键盘行为的按钮行用 `design::list_button(button, selected, cx)`，紧凑选项用 `design::option_button(id, selected, cx)`，工具筛选用 `design::filter_control(button, selected, cx)`。详见生成工程的 `crates/ui/src/design.rs` |
| 滚动 | 统一使用 `lesportal_ui::ScrollContainer`，见 `crates/ui/src/scroll/container.rs` |
| 图标 | 用 `design::sized_icon(icon, design::TOOL_ICON_SIZE)` 为工具栏图标选择尺寸，行内状态标记用 `design::INDICATOR_ICON_SIZE`。控件使用完整图标集时调用 `lesportal_ui::kit_icon(gpui_kit::assets::IconName::Keyboard)`。插件页面不得自行通过资源路径加载图标。动作图标用 `IconCatalog` 查询、`IconView` 显示、`IconPicker` 选择。见 `crates/ui/src/icons.rs` 和 `crates/ui/src/icons/picker.rs` |

在有尺寸约束的父容器内，为每个视口分配唯一且稳定的元素 ID。纵向布局可让视口直接用 `.flex_1().min_h_0()` 占用标题下的剩余高度。若中间还有普通容器，给它确定的高度，再让视口填满。否则外框可能截断列表，而视口仍按全部内容计算高度。下例中的 `content` 是当前视图已构造的结果内容，沿用模板的 GPUI 导入。

```rust
lesportal_ui::ScrollContainer::vertical(
    div().id("tool-results").size_full().child(content),
).with_scrollbar()
```

横向视口用 `ScrollContainer::horizontal`。等高虚拟列表用 `ScrollContainer::uniform_list(list, &handle)`，将 `UniformListScrollHandle` 保存在视图中供键盘定位。需要用键盘定位不等高的条目时，用 `ScrollContainer::tracked_vertical("results", &self.scroll, list, cx)`。`list` 是带稳定 ID 的 `div()`，条目直接作为它的子元素。双轴画布用 `ScrollContainer::two_axis("preview", &self.scroll, canvas, cx)`，已包含两条滚动条。两种入口都复用视图保存的 `Entity<ScrollHandle>`，无需自行调用 `track_scroll`。

沿用 Kit 主题的正文、次要文字和焦点色。暗色主题用深灰底与柔和的近白正文，说明文字也要清晰。选中行用底色加字重或标记，键盘焦点用独立的实线轮廓。左侧短竖条仅用于突出同组唯一的当前位置，普通列表和勾选项无需额外添加。为文字缩放、中文输入法和小工作区留出空间。库中缺少控件时优先组合现有组件，交付时注明名称、缺少的能力、基础组件及维护位置。

### 窗口内反馈

新版共享库提供 `design::feedback_row(design::FeedbackTone::Success, message, scale, cx)`，可在反馈行追加当前窗口的操作按钮。说明和进度用 `Information`，需要修正的失败用 `Error`，持续风险用独立的 `Warning`。窗口页管理对象、请求、关闭和替换时机。保留可操作结果，取消不报错，成功不能覆盖存储警告。不要把完整私人路径拼进公共提示。旧 SDK 缺少入口时请更新整套 SDK。

保存字段时使用 `design::save_feedback(pending, error.as_deref(), scale, cx)`。它返回可选的反馈行，可由字段容器通过 `.children(...)` 承载。每项以所属窗口、目标、字段和请求区分，同样的错误文字可以对应不同字段。防重从提交时开始，独立开关可延迟 400 ms 再显示等待提示。互斥项保留上次确认值，表单保存期间保护输入和取消操作，失败保留草稿。对异步文件定位，返回时复核请求和结果授权，临时读取失败可提供重试。不要把同一失败同时写入表单和页面提示。

需要延迟进度时在提交处用 `let delay = design::feedback_delay(cx);` 创建共享计时器。在异步任务中等待 `delay.await`，再核对窗口、请求和操作阶段。快速完成时跳过进度。失败后保留输入和可用的中间结果，例如复制已完成、打开失败时只重试打开。共同的输入限制在原文下提示一次，某一来源失败只在该来源处理。

### 桌面短提示

在视图中保留一个 `lesportal_ui::TransientHint::default()` 实例。`point` 为目标屏幕内的物理像素坐标 `[x, y]`，`text` 为一行静态文案（`&'static str`），`cx` 为应用上下文。常规成功保持安静，Host 已反馈的结果无需插件重复提示。

- 状态变化使用 `show(point, text, cx)` 或等效的 `show_at_top(point, text, cx)`。失败有可见入口时，优先在原处说明下一步。随 Host 分发的官方插件把桌面提醒交给 Host 统一处理。
- 独立工程确需无焦点的失败提示时，`show_attention(point, text, cx, complete)` 持续 3 秒。立即返回的错误由调用方处理，成功开始后通过 `complete(Result<(), HintError>)` 区分正常收起和未能完整呈现。提前替换或撤下会取消回调。撤下当前失败提示前可用 `attention_presented()` 判断完整画面是否已持续至少 1 秒。不能据此认定用户已读。
- 共享组件统一在工作区上方居中显示提示，从中心展开并淡入（120 ms），停稳后向中心收起并淡出（80 ms）。系统关闭动画时直接显隐。使用旧版组件的插件需更新 SDK 并重新构建才能采用这一行为。
- 连续调用同一实例会替换文案并重新计时。提前撤下用 `dismiss(cx)`。无需自行创建窗口、计时或叠加动画。

## 列表与状态

可聚焦行通过 `on_click` 同时处理鼠标和键盘激活，避免再为同一动作注册回车和空格。窗口快捷键要保留焦点控件的输入，例如按钮的空格键和滑块的方向键。预览窗口用 `lesportal_ui::toggle_maximized(window)` 在最大化与原窗口大小之间切换。

可用控件的点击范围内显示手型。给共享按钮、复选框或开关设置禁用状态时，导入 `use lesportal_ui::design::Disableable;` 后调用 `.disabled(busy)`，避免同时导入 Kit 的同名 trait。加载中的按钮也要同步禁用。单选项、选项卡与滑块需要禁用时分别用 `design::radio_with_disabled(id, label, scale, busy)`、`design::tab_with_disabled(label, current, busy)` 和 `design::slider_with_disabled(state, label, busy)`。禁用整个组时对组内每项传入相同状态，避免外围留白或禁用项误显示手型。

带框列表圆角 12 DIP，悬停底到邻近边框各留 8 DIP，行圆角 4 DIP，行内水平 12、垂直 8 DIP。外层已使用 `inset_list` 时不要再包一层内边距。等高虚拟行保留原步长，把 `LIST_INSET` 放在视口外。使用 `with_scrollbar()`、`with_subtle_scrollbar()` 或 `with_reading_scrollbar()` 后，容器在纵向视口右侧或横向视口底部统一预留 `SCROLL_GUTTER`。行和子面板无需重复留边。`two_axis` 将两条轨道放在画布视口外，实测 `handle.bounds()` 已经扣除轨道，适应窗口和指针定位可直接使用。

所有带滚动条的视口自动在闲置时降低滑块亮度，滚动、悬停滑块和拖动时恢复清晰显示。短轨道会自动缩短滑块的最小长度，给拖动留出空间。页面无需自行计时或根据内容区域的悬停状态切换滚动条样式。

让可见反馈对应点击范围。打开详情的区域与开关、菜单作为同级控件，按 Tab 可依次到达。给可操作行补齐角色、辅助名称和键盘操作。选中保持底色，键盘焦点用独立轮廓，禁用时同时关闭动作和按压反馈。编辑后要恢复原行焦点，可用 `ListRow::track_focus(&handle)` 绑定该行的焦点句柄。仅把句柄绑定到对应的可操作行。普通交互行使用 `design::ListRow`，获准的自绘控件从 `design::RowColors::new(cx)` 读取当前主题的状态色。普通表单行由控件各自响应。

按文字倍率同时调整字号与行高，在浅色和暗色主题下检查描述、焦点和选中项。图标、文字、按钮在鼠标进出时保持原位。

## 在独立窗口选择图标

公开动作的自定义图标由 Host 保存，插件提供[清单默认值](actions.md#动作图标)。如果插件窗口还允许用户给自己的条目选图，可复用 `window` 模板附带的 `lesportal_ui`。组件支持搜索分类、最近使用、收藏、本地 PNG 和 JPEG、从 EXE 提取图标，以及恢复默认。组件不会读写 Host 的动作偏好。

R5 的窗口模板在 `plugin/src/window.rs` 中提供了可操作的示例。视图保存 `picker: Option<Entity<IconPicker>>`、`appearance: IconAppearance` 和 `history: IconHistory`，均可用默认值初始化。打开时传入本层外观和上层默认值。

```rust
use lesportal_ui::{IconAppearance, IconChoice, IconEvent, IconPicker};

let current = self.appearance.clone();
let history = self.history.clone();
let preview = IconAppearance {
    choice: IconChoice::Builtin("folder".into()),
    ..Default::default()
};
let picker = cx.new(|cx| {
    IconPicker::new_styled(current, preview, "恢复默认", history, false, window, cx)
});
cx.subscribe_in(&picker, window, |view, picker, event: &IconEvent, _, cx| {
    match event {
        IconEvent::Apply(choice) => {
            if *choice != view.appearance.choice {
                view.history.remember(choice);
            }
            view.appearance = picker.read(cx).appearance();
            view.picker = None;
        }
        IconEvent::Cancel => view.picker = None,
        IconEvent::History(history) => view.history = history.clone(),
        IconEvent::Failed(step, code) => {
            // 在此接入插件的本地诊断，仅记录失败步骤和可用的系统错误码。
            eprintln!("icon_step={step} os_code={code:?}");
        }
    }
    cx.notify();
}).detach();
picker.update(cx, |p, cx| p.focus(window, cx));
self.picker = Some(picker);
cx.notify();
```

独立窗口的 `main_window` 参数填 `false`。参照窗口模板，将选择器实体放在有明确可用高度的纵向弹性容器里，例如 `ScrollContainer::vertical(div().id("icon-picker").size_full().flex().flex_col().child(picker.clone())).with_scrollbar()`。图标网格占满控件之外的剩余高度，展开调色面板时自动收缩。空间放不下一行图标和全部控件时，可滚动外层访问底部按钮。分类栏和图标网格保留各自的滚动。

显示时先取 `let icon = self.appearance.resolved(&inherited);`，其中 `inherited` 是当前上层的 `IconAppearance`。用 `IconView::styled(&icon, IconSurface::List, cx)` 显示列表图标，详情用 `Detail`，圆形预览用 `Wheel`。保存时使用 `self.appearance`，可保留只改底色、图形跟随上层的关系。只选图形时用 `IconPicker::new`，再按下方示例用 `IconView::render` 显示。

- `IconStyle` 的前景和背景各用一个 `IconPaint`。默认 `Inherit` 取上层设置，`Auto` 按当前图形计算。用 `IconStyle::preset(IconPreset::Teal)` 指定整组配色。也可单独指定 `IconPaint::Custom(IconRgb::new(0x315fa8))`。透明只适用于背景。读取外部数据后调用 `style.validate()`。
- 内置图标的显示对比度不足 4.5:1 时，组件调整图形明暗，保存的原色保持不变。图片保留原色，默认透明底。请保留原始图形和样式，避免把特定主题的底色画进 PNG。

当图形和颜色都有本层设置时，可以「仅恢复图形」保留配色。顶部恢复按钮清除本层全部外观覆盖。示例只更新内存。插件自行决定应用时保存还是提交表单后保存，持久化使用自己的数据目录。收藏变化通过 `History` 独立发出，取消选图时不要清空收藏。正式交付时将失败分支接入[脱敏诊断](security.md)，有执行 ID 时一并关联，避免记录选择的路径或图片内容。

- `IconChoice::Default` 表示跟随默认值。显示时先解析为有效的默认图标，再交给 `IconView::render(&choice, design::ACTION_ICON_SIZE, design::ColorToken::ink(cx))`，使用动作图标尺寸和当前主题的前景色。
- `IconChoice::Builtin(String)` 只保存内置 ID，加载时用 `IconCatalog::contains(id)` 检查。缺失时回退到默认值。
- `IconChoice::Png(Arc<[u8]>)` 保存选择器生成的 96 × 96 静态 PNG，最多 64 KiB。读取外部数据时先调用 `IconChoice::validate_png`。分发含图标的插件时请核对[资源许可](packaging.md#附加文件与许可)。

### 选图草稿与关闭

独立窗口示例沿用默认行为。按 Esc 先清空搜索，搜索为空时发出 `IconEvent::Cancel`。需要在弹窗里保护草稿时，可按以下方式接入。

- 创建后用 `picker.update(cx, |p, _| p.delegate_escape_to_dialog())` 把搜索为空时的 Esc 交给外层弹窗。「取消」按钮仍发出 `IconEvent::Cancel`。
- 用 `picker.read(cx).has_changes(&original)` 与打开时本层的 `IconAppearance` 比较。图形、配色和未通过校验的颜色输入都受保护，搜索、分类和收藏不计入草稿。由弹窗结合其他字段决定点击遮罩或按 Esc 能否关闭。
- 异步保存时用 `picker.update(cx, |p, cx| p.set_saving(true, cx))` 锁定选择器，外层同步禁止重复提交和取消。保存成功再关闭，失败时传入 `false` 解除锁定并保留选择。

## 插件窗口前台交接

沿用模板的 `optionalFeatures` 中的 `windows.foregroundHandoff`。以下为清单片段，`open-window` 必须对应已声明的公开动作，`example` 必须对应 `windows` 中的窗口 ID。将片段合入现有字段，保留其他已用的扩展。

```json
{
  "extensions": {
    "windows.foregroundHandoff": {
      "open-window": {"windowId": "example", "mode": "normal"}
    }
  }
}
```

只对用户刚触发的首个窗口进行交接。协商成功并收到 `windows.foreground.invoke` 才走下列流程。收到普通 `action.invoke` 时保留模板的普通开窗路径。

1. 接受动作，按本次 `executionId` 跟踪请求。用 `focus: false` [异步开窗](#异步开窗)，等待成功并确认请求仍有效，再使用 `foreground_window_handle` 取得真实 HWND，连同窗口 ID 发送 `windows.foreground.ready`。
2. 收到匹配的 `windows.foreground.proceed` 后，UI 线程确认请求与窗口仍有效。退出 GPUI 的窗口更新回调后调用一次 `request_window_foreground(hwnd, expected_foreground)`，通过 `windows.foreground.attempted` 回报结果及可取得的系统码。
3. 等 Host 的 `windows.foreground.result` 确认 `activated`，再聚焦输入框。只负责开窗的动作此时可返回 `{"opened":true}`。若还需回贴或代表该次调用发送 AI 请求，保持动作在途直到对应交互完成。
4. 用户切走、取消、失败、超时或断连时，收回本次尚未提交的窗口，忽略重复和迟到消息。关闭单个窗口用 `window.remove_window()`，保留 `QuitMode::Explicit`，由会话结束驱动应用退出。

截图动作另有取屏前置步骤，见[桌面交互](capabilities.md#截图动作的桌面交互会话)。

## 由用户在 Host 验收

- 模拟器对已协商的首窗交接返回 `NO_INTERACTIVE_DESKTOP`。在 Host 从命令面板、轮盘和快捷键分别打开有输入框的窗口，预期能直接输入。中途切走应保留新目标的焦点，不出现迟到窗口。
- 关闭后再次打开，预期 IPC 会话仍能接收动作。若插件有后台服务，关闭窗口后原后台选择不变。
- 连续触发开窗并在等待时取消一次，预期取消的请求不会留下窗口或抢走焦点，其他请求按插件的单窗口或多窗口规则处理。
- 在亮色、暗色和跟随系统下，切换透明效果并跨屏调整窗口。正文、次要文字、选中和 Tab 焦点应可区分，实色回退后仍可阅读。缩小窗口并放大文字，键盘和滚动条应能抵达末项。
- 有动效时，在过渡中再次切换或取消，核对操作对象和焦点。开启系统减少动画后重复操作，预期结果一致，提示仍可读。
