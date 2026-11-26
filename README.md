# LesPortal

面向 Windows 10/11 x64 的插件驱动桌面效率平台。用户可以通过键盘命令面板和 24 位鼠标轮盘调用同一注册动作。首版以离线便携包交付 Host，默认不附带业务工具。开发者用 Rust 编写插件，自定义窗口使用 GPUI。

M2 已提供 Windows x64 便携包，平台、SDK 和示例分别分发。可从插件库导入本地 ZIP，配置插件、查看任务与诊断，卸载时默认保留数据。同一稳定 ID 重装后可恢复兼容配置，重新确认信任后启用。Win10 后台验证已执行，原生桌面验收待用户核对。[平台包](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73/LesPortal-M2-win-x64.zip) · [SDK 和全部示例](target/m2-complete-packages/LesPortal-releases/20261120T135736Z-a7eacc50261345b795dae5d0cfb56d73) · [后台验证记录](07_质量测试与验收/18_M2_完整版本_Win10后台验证记录.md) · [统一验收清单](07_质量测试与验收/17_M2_完整开发交付与统一验收.md)

- 项目进度和阅读顺序见 [项目索引](PROJECT_INDEX.md)。
- 首版范围与业务预装延期决定见 [生效裁决](00_文档治理/04_V2.7最终收敛裁决与优先级.md)。
- 首个工程里程碑及阶段退出条件见 [实施路线](08_实施规划与AI协作/02_MVP与迭代路线图.md)。
- 工具链锁版和双平台实测要求见 [Gate0 清单](07_质量测试与验收/04_Rust_GPUI_Gate0实施验收清单.md)。
