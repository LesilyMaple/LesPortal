mod export;
pub(super) mod preview;

use super::import_types::ImportRow;
use super::{
    Action,
    editor::Editor,
    presentation::{column, hint, row},
};
use export::ExportPanel;
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        label::Label,
    },
    prelude::*,
    *,
};
use preview::{ImportPanel, Location};
use std::path::Path;

pub(super) enum Transfer {
    None,
    Reading,
    Import(ImportPanel),
    Export(ExportPanel),
}

impl Transfer {
    pub(super) fn busy(&self) -> bool {
        match self {
            Self::None => false,
            Self::Reading => true,
            Self::Import(panel) => panel.busy,
            Self::Export(panel) => panel.busy,
        }
    }
}

#[derive(Clone)]
enum OpenFiles {
    Import,
    Relocate {
        token: String,
        index: usize,
        field: Location,
    },
}

fn error_code(err: &(dyn std::error::Error + 'static)) -> Option<u32> {
    err.downcast_ref::<std::io::Error>()
        .and_then(|e| e.raw_os_error())
        .map(|c| c as u32)
}

impl Editor {
    pub(super) fn end_transfer(&mut self) {
        if let Transfer::Import(panel) = &self.transfer {
            let _ = self.tx.send(Action::DiscardPreview {
                owner: self.execution.clone(),
                token: panel.token.clone(),
            });
        }
        self.transfer = Transfer::None;
    }

    pub(super) fn transfer_error(&mut self, message: String) {
        match &mut self.transfer {
            Transfer::Import(panel) => panel.busy = false,
            Transfer::Export(panel) => panel.busy = false,
            _ => self.transfer = Transfer::None,
        }
        self.notice = message;
    }

    fn send_transfer(&mut self, action: Action) {
        if !self.ready() {
            self.transfer_error("窗口正在重新激活，请稍后重试。".into());
        } else if self.tx.send(action).is_err() {
            self.transfer_error("管理会话已结束，请重新打开脚本管理。".into());
        }
    }

    pub(super) fn import_preview(
        &mut self,
        token: String,
        rows: Vec<ImportRow>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.transfer, Transfer::Reading) || rows.is_empty() {
            let _ = self.tx.send(Action::DiscardPreview {
                owner: self.execution.clone(),
                token,
            });
            if rows.is_empty() {
                self.transfer_error("所选文件中没有可导入的动作。".into());
            }
            return;
        }
        self.notice.clear();
        self.transfer = Transfer::Import(ImportPanel::new(token, rows, w, cx));
    }

    fn choose_files(&mut self, intent: OpenFiles, w: &mut Window, cx: &mut Context<Self>) {
        if self.picking || self.pending || self.transfer.busy() || !self.live() {
            return;
        }
        self.recording = None;
        self.picking = true;
        let directory = matches!(
            intent,
            OpenFiles::Relocate {
                field: Location::Directory,
                ..
            }
        );
        let import = matches!(intent, OpenFiles::Import);
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: import,
            prompt: Some(
                if import {
                    "选择动作包或脚本文件"
                } else {
                    "选择新位置"
                }
                .into(),
            ),
        });
        cx.spawn_in(w, async move |v, cx| {
            let result = paths.await;
            let _ = cx.update(|w, cx| {
                v.update(cx, |v, cx| {
                    v.picking = false;
                    if !v.live() {
                        return;
                    }
                    match result {
                        Ok(Ok(Some(paths))) if !paths.is_empty() => match intent {
                            OpenFiles::Import if matches!(v.transfer, Transfer::None) => {
                                v.transfer = Transfer::Reading;
                                v.notice.clear();
                                v.send_transfer(Action::PreviewImport {
                                    owner: v.execution.clone(),
                                    paths,
                                });
                            }
                            OpenFiles::Relocate {
                                token,
                                index,
                                field,
                            } => {
                                if let Transfer::Import(panel) = &mut v.transfer
                                    && panel.token == token
                                {
                                    panel.relocate(
                                        index,
                                        field,
                                        paths[0].to_string_lossy().into_owned(),
                                        w,
                                        cx,
                                    );
                                }
                            }
                            _ => {}
                        },
                        Ok(Err(e)) => {
                            v.picker_failed("IMPORT_PICKER_FAILED", error_code(e.root_cause()))
                        }
                        Err(_) => v.picker_failed("IMPORT_PICKER_FAILED", None),
                        _ => {}
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn picker_failed(&mut self, step: &'static str, code: Option<u32>) {
        self.notice = "文件选择窗口不可用，请重试。".into();
        let _ = self
            .tx
            .send(Action::Report(self.execution.clone(), step.into(), code));
    }

    fn save_destination(
        &mut self,
        name: String,
        items: Vec<(String, u64, bool)>,
        plain: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picking || self.transfer.busy() {
            return;
        }
        self.picking = true;
        let path = cx.prompt_for_new_path(Path::new(""), Some(&name));
        let expected = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_owned);
        cx.spawn_in(w, async move |v, cx| {
            let result = path.await;
            let _ = cx.update(|_, cx| {
                v.update(cx, |v, cx| {
                    v.picking = false;
                    if !v.live() || !matches!(v.transfer, Transfer::Export(_)) {
                        return;
                    }
                    match result {
                        Ok(Ok(Some(destination))) => {
                            // Keep Windows' overwrite confirmation attached to exactly the path it displayed.
                            if let Some(ext) = expected
                                && !destination
                                    .extension()
                                    .is_some_and(|actual| actual.eq_ignore_ascii_case(&ext))
                            {
                                v.notice =
                                    format!("请在文件名中保留 .{ext} 扩展名，再选择保存位置。");
                            } else {
                                if let Transfer::Export(panel) = &mut v.transfer {
                                    panel.busy = true;
                                }
                                v.notice.clear();
                                v.send_transfer(Action::Export {
                                    owner: v.execution.clone(),
                                    destination,
                                    items,
                                    plain,
                                });
                            }
                        }
                        Ok(Err(e)) => {
                            v.picker_failed("EXPORT_PICKER_FAILED", error_code(e.root_cause()))
                        }
                        Err(_) => v.picker_failed("EXPORT_PICKER_FAILED", None),
                        _ => {}
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    pub(super) fn import_button(&self, cx: &mut Context<Self>) -> Button {
        self.button("import-actions")
            .outline()
            .small()
            .label("导入…")
            .tab_stop(true)
            .disabled(self.pending || self.picking || self.confirmation.is_some())
            .on_click(cx.listener(|v, _, w, cx| v.choose_files(OpenFiles::Import, w, cx)))
    }

    pub(super) fn export_button(&self, cx: &mut Context<Self>) -> Button {
        self.button("export-actions")
            .outline()
            .small()
            .label("导出…")
            .tab_stop(true)
            .disabled(
                self.pending
                    || self.picking
                    || self.confirmation.is_some()
                    || self.entries.is_empty(),
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.open_export(false, cx);
            }))
    }

    pub(super) fn open_export(&mut self, plain: bool, cx: &mut Context<Self>) {
        if self.picking || self.pending || self.transfer.busy() || self.confirmation.is_some() {
            return;
        }
        self.recording = None;
        self.transfer = Transfer::Export(ExportPanel::new(
            self.selected.as_ref(),
            &self.entries,
            plain,
        ));
        self.notice.clear();
        cx.notify();
    }

    pub(super) fn action_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut items = vec!["导出动作包…".into()];
        if let Some(entry) = self
            .entries
            .iter()
            .find(|e| Some(&e.id) == self.selected.as_ref())
            && crate::filenames::native_filename(&entry.script).is_some()
        {
            items.push("另存为普通脚本…".into());
        }
        self.choose(
            "saved-action-menu",
            "更多",
            items,
            None,
            cx,
            |v, index, _, cx| {
                v.open_export(index == 1, cx);
            },
        )
    }

    pub(super) fn retry_sync_button(&self, cx: &mut Context<Self>) -> Button {
        self.button("retry-catalog-sync")
            .outline()
            .small()
            .label("重试同步")
            .tab_stop(true)
            .disabled(self.pending || self.transfer.busy())
            .on_click(cx.listener(|v, _, _, cx| {
                v.send_transfer(Action::RetrySync {
                    owner: v.execution.clone(),
                });
                cx.notify();
            }))
    }

    fn transfer_footer(&self, primary: Button, cx: &mut Context<Self>) -> Div {
        column()
            .p(px(12.))
            .border_t_1()
            .border_color(cx.theme().border)
            .flex_shrink_0()
            .when(!self.notice.is_empty(), |f| {
                f.child(hint(self.notice.clone(), cx))
            })
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        self.button("leave-transfer")
                            .outline()
                            .label(if self.embedded.is_some() && !self.editing {
                                "返回脚本列表"
                            } else {
                                "返回编辑器"
                            })
                            .tab_stop(true)
                            .disabled(self.picking || self.transfer.busy())
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.end_transfer();
                                v.notice.clear();
                                if v.editing {
                                    v.fields.name.focus_handle(cx).focus(w, cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(primary),
            )
    }

    fn compact_transfer(&self, w: &Window) -> bool {
        self.embedded.is_some()
            && (w.viewport_size().width < px(920.) || w.viewport_size().height < px(540.))
    }

    pub(super) fn transfer_page(&self, w: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let page = column()
            .size_full()
            .gap_0()
            .min_h_0()
            .text_color(cx.theme().foreground);
        Some(match &self.transfer {
            Transfer::None => return None,
            Transfer::Reading => page
                .items_center()
                .justify_center()
                .child(Label::new("正在读取导入文件…")),
            Transfer::Export(panel) => page.child(self.export_page(panel, w, cx)),
            Transfer::Import(panel) => page.child(self.preview_page(panel, w, cx)),
        })
    }
}
