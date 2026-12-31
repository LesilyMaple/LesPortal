use super::*;
use crate::media::Ffmpeg;

const SETTINGS: &str = "「插件管理 → 截图 → 录屏设置」";

impl Model {
    pub(super) fn start_live(&self, area: Area, tool: Option<Ffmpeg>, cx: &mut App) {
        let run = self.run.clone();
        run.clear(cx);
        let monitors = self.monitors.clone();
        let displays = self.recording_displays.clone();
        cx.defer(move |cx| {
            if !run.ended.get() {
                native::flush();
                run.ticket.release();
                if run.ticket.cancelled.load(Ordering::Acquire) {
                    run.finish(Ok(None), cx);
                    return;
                }
                if let Err(e) = live::open(tool, area, &monitors, &displays, run.clone(), cx) {
                    run.finish(Err(e), cx);
                }
            }
        });
    }
}

impl Overlay {
    pub(super) fn recording_command(
        &self,
        m: &mut Model,
        area: Area,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let run = m.run.clone();
        let owner = w.window_handle();
        w.focus(&self.focus, cx);
        let Some(directory) =
            std::env::var_os("LESPORTAL_PLUGIN_DATA_DIR").filter(|p| !p.is_empty())
        else {
            run.ticket
                .error("FFMPEG_CONFIG_INVALID", "缺少插件数据目录");
            m.notice = "缺少插件数据目录，无法读取录屏设置，请重启 LesPortal 后重试".into();
            return;
        };
        let cancelled = run.ticket.cancelled.clone();
        let task = cx
            .background_executor()
            .spawn(async move { Ffmpeg::load(std::path::Path::new(&directory), &cancelled) });
        let model = self.model.clone();
        m.notice.clear();
        m.busy = true;
        cx.spawn(async move |_, cx| {
            let result = task.await;
            if !run.owns_window(owner) {
                return;
            }
            cx.update(|cx| {
                let mut m = model.borrow_mut();
                m.busy = false;
                match result {
                    Ok(Some(tool)) => m.start_live(area, Some(tool), cx),
                    Ok(None) => {
                        m.notice = format!("请先在{SETTINGS}中配置 FFmpeg");
                    }
                    Err(error) => {
                        run.ticket.error(error.code, &error.cause);
                        m.notice = format!("{}。请前往{SETTINGS}", error.message);
                    }
                }
                cx.refresh_windows();
            });
        })
        .detach();
    }
}
