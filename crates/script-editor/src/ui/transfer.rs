mod export;
pub(super) mod preview;

use super::import_types::ImportRow;
use super::{
    Action,
    editor::{Editor, Navigation},
};
use export::ExportPanel;
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        label::Label,
    },
    prelude::*,
    *,
};
use lesportal_ui::design::{self, Disableable, field as column, hint, inline_row as row};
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
            self.transfer_error("请稍后重试。".into());
        } else if self.tx.send(action).is_err() {
            self.tx
                .disconnected(&self.execution, "TRANSFER_DISCONNECTED");
            self.transfer_error("请重新打开脚本管理。".into());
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
        if self.picking || self.pending() || self.transfer.busy() || !self.live() {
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

    pub(super) fn transfer_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let button = self
            .button("script-transfers")
            .ghost()
            .icon(lesportal_ui::kit_icon(IconName::Ellipsis))
            .size(design::CONTROL_HEIGHT)
            .tooltip("导入或导出动作")
            .accessibility_label("更多操作，导入或导出动作");
        if self.waiting_for_icons() {
            return button.disabled(true).into_any_element();
        }
        self.popup(
            button,
            vec!["导入…".into(), "导出…".into()],
            None,
            cx,
            |v, index, w, cx| {
                if !v.ready() || v.is_busy() || v.waiting_for_icons() {
                    return;
                }
                if index == 0 {
                    v.choose_files(OpenFiles::Import, w, cx);
                } else if !v.entries.is_empty() {
                    v.open_export(false, cx);
                }
            },
        )
        .into_any_element()
    }

    pub(super) fn import_button(&self, cx: &mut Context<Self>) -> Button {
        self.button("import-actions")
            .outline()
            .when(self.embedded.is_none(), |b| b.small())
            .when(self.embedded.is_some(), |b| {
                b.icon(lesportal_ui::kit_icon(IconName::FileDown))
            })
            .label("导入…")
            .tab_stop(true)
            .disabled(
                self.pending()
                    || self.picking
                    || self.confirmation.is_some()
                    || self.waiting_for_icons(),
            )
            .on_click(cx.listener(|v, _, w, cx| v.choose_files(OpenFiles::Import, w, cx)))
    }

    pub(super) fn export_button(&self, cx: &mut Context<Self>) -> Button {
        self.button("export-actions")
            .outline()
            .when(self.embedded.is_none(), |b| b.small())
            .when(self.embedded.is_some(), |b| {
                b.icon(lesportal_ui::kit_icon(IconName::FileUp))
            })
            .label("导出…")
            .tab_stop(true)
            .disabled(
                self.pending()
                    || self.picking
                    || self.confirmation.is_some()
                    || self.waiting_for_icons()
                    || self.entries.is_empty(),
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.open_export(false, cx);
            }))
    }

    pub(super) fn open_export(&mut self, plain: bool, cx: &mut Context<Self>) {
        if !plain && self.waiting_for_icons() {
            self.notice = "正在读取动作图标，请稍后导出。".into();
            cx.notify();
            return;
        }
        if self.picking || self.pending() || self.transfer.busy() || self.confirmation.is_some() {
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
            |v, index, _, cx| v.open_export(index == 1, cx),
        )
    }

    pub(super) fn retry_sync_button(&self, cx: &mut Context<Self>) -> Div {
        let retry = |id: &'static str, label: &'static str, use_local: Option<bool>| {
            self.button(id)
                .outline()
                .small()
                .label(label)
                .tab_stop(true)
                .disabled(self.pending() || self.transfer.busy())
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.send_transfer(Action::RetrySync {
                        owner: v.execution.clone(),
                        use_local,
                    });
                    cx.notify();
                }))
        };
        if self.icons.conflict {
            column()
                .child(hint("平台上的图标也有修改，请选择要保留的版本。", cx))
                .child(
                    design::actions()
                        .child(retry("keep-host-icon", "保留平台图标", Some(false)))
                        .child(retry("retry-local-icon", "用本次图标重试", Some(true))),
                )
        } else {
            row().child(retry("retry-catalog-sync", "重试同步", None))
        }
    }

    fn transfer_footer(&self, primary: impl IntoElement, cx: &mut Context<Self>) -> Div {
        let back = self
            .back_button(
                "leave-transfer",
                if self.embedded.is_some() && !self.editing {
                    "返回我的动作"
                } else {
                    "返回编辑器"
                },
            )
            .disabled(self.is_busy())
            .on_click(cx.listener(|v, _, w, cx| {
                if v.is_busy() || v.confirmation.is_some() {
                    return;
                }
                if v.has_import_draft(cx) {
                    v.confirmation = Some(Navigation::EndTransfer);
                    cx.notify();
                } else {
                    v.navigate_now(Navigation::EndTransfer, w, cx);
                }
            }));
        self.transfer_actions(back, primary, cx)
    }

    fn transfer_actions(
        &self,
        back: Button,
        primary: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> Div {
        column()
            .p(design::COMPACT_PADDING)
            .when(matches!(self.transfer, Transfer::Import(_)), |bar| {
                bar.py(design::COMPACT_INSET)
            })
            .border_t(design::HAIRLINE.pixels())
            .border_color(cx.theme().border)
            .flex_shrink_0()
            .when(!self.notice.is_empty(), |f| {
                f.child(hint(self.notice.clone(), cx))
            })
            .child(design::form_row().flex_wrap().child(back).child(primary))
    }

    fn compact_transfer(&self, w: &Window) -> bool {
        let size = w.viewport_size();
        if let Some(embedded) = &self.embedded {
            (embedded.hooks.content_width)(w) < px(660.) * embedded.text_scale
                || size.height < px(540.) * embedded.text_scale
        } else {
            size.height < px(460.) || size.width < px(620.)
        }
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
