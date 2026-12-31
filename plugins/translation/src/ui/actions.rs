use super::*;
use windows_sys::Win32::{
    Foundation::{GetLastError, GlobalFree, HWND},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};

struct Failure {
    step: &'static str,
    message: &'static str,
    code: Option<u32>,
}

impl Failure {
    fn windows(step: &'static str, message: &'static str) -> Self {
        let code = unsafe { GetLastError() };
        Self {
            step,
            message,
            code: (code != 0).then_some(code),
        }
    }
}

fn copy_text(window: &Window, text: &str) -> Result<(), Failure> {
    let owner = lesportal_ui::foreground_window_handle(window) as HWND;
    if owner.is_null() || text.contains('\0') {
        return Err(Failure {
            step: "COPY_TEXT_INVALID",
            message: "无法将完整文本写入剪贴板。",
            code: None,
        });
    }
    let wide: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let allocation = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(wide.as_slice()));
        if allocation.is_null() {
            return Err(Failure::windows("COPY_ALLOC_FAILED", "复制失败，请重试。"));
        }
        let dst = GlobalLock(allocation).cast::<u16>();
        if dst.is_null() {
            let error = Failure::windows("COPY_LOCK_FAILED", "复制失败，请重试。");
            GlobalFree(allocation);
            return Err(error);
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        GlobalUnlock(allocation);
        if OpenClipboard(owner) == 0 {
            let error = Failure::windows("COPY_OPEN_FAILED", "剪贴板正忙或不可用，请重试。");
            GlobalFree(allocation);
            return Err(error);
        }
        let result = if EmptyClipboard() == 0 {
            Err(Failure::windows(
                "COPY_EMPTY_FAILED",
                "无法写入剪贴板，请重试。",
            ))
        } else if SetClipboardData(CF_UNICODETEXT.into(), allocation).is_null() {
            Err(Failure::windows(
                "COPY_SET_FAILED",
                "剪贴板已清空，文本写入失败，请重试。",
            ))
        } else {
            Ok(())
        };
        // Windows owns the allocation once SetClipboardData succeeds.
        if result.is_err() {
            GlobalFree(allocation);
        }
        if CloseClipboard() == 0 && result.is_ok() {
            return Err(Failure::windows(
                "COPY_CLOSE_FAILED",
                "已写入文本，剪贴板未能释放，请重试。",
            ));
        }
        result
    }
}

impl TranslationWindow {
    pub(super) fn same_result(
        &mut self,
        provider: Source,
        sequence: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        self.refresh_sources(cx);
        if self.sync_source(cx) {
            cx.notify();
            return false;
        }
        !self.closing && self.selected(provider) && self.panel(provider).request == sequence
    }

    fn show_operation(
        &mut self,
        provider: Source,
        result: Result<(), Failure>,
        cx: &mut Context<Self>,
    ) {
        let notice = result.err().map(|f| {
            self.report(&self.execution, f.step, f.code);
            f.message
        });
        self.panel_mut(provider).notice = notice;
        cx.notify();
    }

    pub(super) fn copy_result(
        &mut self,
        provider: Source,
        request: u64,
        index: Option<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.same_result(provider, request, cx) {
            return;
        }
        let result = match &self.panel(provider).result {
            ResultView::Text(text) if index.is_none() => copy_text(window, text),
            ResultView::Ready(translation) => {
                // Use the same content for a single row and for the whole
                // result. Context notes, parts of speech and examples stay in the UI.
                let parts: Vec<&str> = match translation {
                    Translation::EnglishToChinese { meanings, .. } => {
                        meanings.iter().map(|row| row.text.as_str()).collect()
                    }
                    Translation::ChineseToEnglish { alternatives } => {
                        alternatives.iter().map(|row| row.text.as_str()).collect()
                    }
                };
                if let Some(index) = index {
                    let Some(text) = parts.get(index) else {
                        return;
                    };
                    copy_text(window, text)
                } else {
                    copy_text(window, &parts.join("\r\n"))
                }
            }
            _ => return,
        };
        self.copied = result.is_ok().then(|| {
            let delay = cx
                .background_executor()
                .timer(std::time::Duration::from_secs(2));
            CopyFeedback {
                provider,
                index,
                _clear: cx.spawn(async move |view, cx| {
                    delay.await;
                    let _ = view.update(cx, |v, cx| {
                        v.copied = None;
                        cx.notify();
                    });
                }),
            }
        });
        self.show_operation(provider, result, cx);
    }
}
