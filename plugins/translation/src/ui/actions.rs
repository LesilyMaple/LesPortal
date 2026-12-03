use super::*;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{GetLastError, GlobalFree, HWND},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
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
            return Err(Failure::windows(
                "COPY_ALLOC_FAILED",
                "剪贴板内存分配失败，请重试。",
            ));
        }
        let dst = GlobalLock(allocation).cast::<u16>();
        if dst.is_null() {
            let error = Failure::windows("COPY_LOCK_FAILED", "无法写入剪贴板内存，请重试。");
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

fn open_website() -> Result<(), Failure> {
    let url: Vec<_> = crate::youdao::WEBSITE
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let status = unsafe {
        ShellExecuteW(
            null_mut(),
            windows_sys::w!("open"),
            url.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if status <= 32 {
        return Err(Failure {
            step: "YOUDAO_BROWSER_OPEN_FAILED",
            message: "原文已复制。打开有道原站失败，请检查默认浏览器后重试。",
            code: Some(status as u32),
        });
    }
    Ok(())
}

fn entry_text(entry: &Entry) -> String {
    let mut lines = vec![entry.headword.clone()];
    lines.extend(entry.uk_phonetic.iter().map(|s| format!("英 {s}")));
    lines.extend(entry.us_phonetic.iter().map(|s| format!("美 {s}")));
    if entry.uk_phonetic.is_none() && entry.us_phonetic.is_none() {
        lines.extend(entry.phonetic.iter().cloned());
    }
    lines.extend(
        entry
            .meanings
            .iter()
            .map(|meaning| match &meaning.part_of_speech {
                Some(pos) => format!("{pos}  {}", meaning.text),
                None => meaning.text.clone(),
            }),
    );
    for example in &entry.examples {
        lines.push(example.text.clone());
        lines.extend(example.translation.iter().cloned());
    }
    lines.retain(|line| !line.is_empty());
    lines.join("\r\n")
}

impl TranslationWindow {
    pub(super) fn same_result(
        &mut self,
        provider: Source,
        sequence: u64,
        cx: &mut Context<Self>,
    ) -> bool {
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
        success: &'static str,
        cx: &mut Context<Self>,
    ) {
        let notice = match result {
            Ok(()) => OperationNotice {
                message: success,
                failed: false,
            },
            Err(f) => {
                let _ = self.tx.send(UiAction::Report {
                    execution: self.execution.clone(),
                    step: f.step,
                    system_code: f.code,
                });
                OperationNotice {
                    message: f.message,
                    failed: true,
                }
            }
        };
        self.panel_mut(provider).notice = Some(notice);
        cx.notify();
    }

    pub(super) fn copy_ai(&mut self, request: u64, window: &Window, cx: &mut Context<Self>) {
        if !self.same_result(Source::Ai, request, cx) {
            return;
        }
        let ResultView::Ready(translation) = &self.ai.result else {
            return;
        };
        let parts: Vec<&str> = match translation {
            Translation::EnglishToChinese { meanings, .. } => {
                meanings.iter().map(|row| row.text.as_str()).collect()
            }
            Translation::ChineseToEnglish { alternatives } => {
                alternatives.iter().map(|row| row.text.as_str()).collect()
            }
        };
        self.show_operation(
            Source::Ai,
            copy_text(window, &parts.join("\r\n")),
            "AI 译文已复制。",
            cx,
        );
    }

    pub(super) fn copy_entry(
        &mut self,
        sequence: u64,
        sentence: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.same_result(Source::Youdao, sequence, cx) {
            return;
        }
        let ResultView::Entry(entry) = &self.youdao.result else {
            return;
        };
        let copied = if sentence {
            let Some(text) = &entry.translation else {
                return;
            };
            copy_text(window, text)
        } else {
            copy_text(window, &entry_text(entry))
        };
        self.show_operation(
            Source::Youdao,
            copied,
            if sentence {
                "译文已复制。"
            } else {
                "词条已复制。"
            },
            cx,
        );
    }

    pub(super) fn copy_and_open(&mut self, sequence: u64, window: &Window, cx: &mut Context<Self>) {
        if !self.same_result(Source::Youdao, sequence, cx) || !self.can_retry(Source::Youdao) {
            return;
        }
        if let Err(failure) = copy_text(window, self.source.as_ref()) {
            self.show_operation(Source::Youdao, Err(failure), "", cx);
            return;
        }
        let owner = self.execution.clone();
        let task = cx.background_executor().spawn(async { open_website() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                if v.execution == owner
                    && v.youdao.request == sequence
                    && v.can_retry(Source::Youdao)
                {
                    v.show_operation(
                        Source::Youdao,
                        result,
                        "已复制原文并打开有道翻译，可在网页中粘贴。",
                        cx,
                    );
                } else if let Err(f) = result {
                    let _ = v.tx.send(UiAction::Report {
                        execution: owner,
                        step: f.step,
                        system_code: f.code,
                    });
                }
            });
        })
        .detach();
    }
}
