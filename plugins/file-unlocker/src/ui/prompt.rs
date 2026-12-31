use super::{
    render::{heading, scroll, tool},
    *,
};
use gpui_kit::component::button::ButtonVariants;

impl Unlocker {
    pub(super) fn prompt(&self, w: &Window, cx: &Context<Self>) -> AnyElement {
        let Some(target) = &self.target else {
            return div().into_any_element();
        };
        let mut body = d::group_card(w, cx).w_full().max_w(px(650.));
        let mut confirm = "继续核对";
        let mut warning = None;
        let mut title = "处理原目标";
        let mut summary = target.display().to_string();
        match &self.pending {
            Some(Intent::Admin) => {
                title = "以管理员身份重新检查";
                confirm = "继续并请求授权";
                warning = Some(
                    "只对本次选定的目标补充查询。系统将请求授权，不会以管理员身份处理文件或结束进程。",
                );
            }
            Some(Intent::Program(action, l)) => {
                let count = self
                    .data
                    .as_ref()
                    .map(|s| {
                        s.locks
                            .iter()
                            .filter(|o| instance(l) == instance(o))
                            .map(|o| &o.path)
                            .collect::<HashSet<_>>()
                            .len()
                    })
                    .unwrap_or(0);
                title = action.label();
                confirm = match action {
                    Action::Close => "发送关闭请求",
                    Action::End => "确认结束整个进程",
                    Action::Restart => "确认重启资源管理器",
                    _ => "切换",
                };
                summary = format!(
                    "{}\n{}\n\n原目标内已发现 {count} 个关联资源，本次核对依据为\n{}",
                    program(l),
                    l.exe
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                    l.path.display()
                );
                warning = Some(match action {
                    Action::Close => {
                        "将请求该进程的所有主窗口正常关闭，请留意保存提示。不会自动强制结束。"
                    }
                    Action::End => {
                        "该进程及其所有窗口将被强制关闭。未保存内容可能丢失，也会影响原目标以外的文件。"
                    }
                    Action::Restart => {
                        "桌面和任务栏将短暂消失，文件夹窗口会关闭。请先确认没有复制、移动等正在进行的操作。"
                    }
                    _ => "请在程序内处理相应文件。",
                });
            }
            Some(Intent::Original(edit, action)) => {
                title = "核对原目标";
                confirm = edit.title();
                if let Some(dest) = match action {
                    FileAction::Rename(n) => Some(target.with_file_name(n)),
                    FileAction::Copy(dir) | FileAction::Move(dir) => Some(dir.join(name(target))),
                    FileAction::Recycle => None,
                } {
                    summary.push_str(&format!("\n\n{}  →  {}", edit.title(), dest.display()));
                }
                if self.data.as_ref().is_some_and(|s| s.is_dir) {
                    summary.push_str("\n\n将处理整个文件夹，包括图中没有显示的内容。总数量未知。");
                }
                warning = Some(match edit {
                    Edit::Recycle => {
                        "仅尝试移入回收站，无法回收时停止。操作前请确认这是要处理的原目标。"
                    }
                    Edit::Copy => {
                        "不覆盖同名目标。遇到链接或无法读取的文件时将停止，已复制的内容会保留。"
                    }
                    Edit::Move => "仅支持同一卷内移动，不覆盖已有内容。",
                    Edit::Rename => {
                        "修改原目标的名称，其他程序中的旧路径可能失效。不会覆盖同名目标。"
                    }
                });
            }
            _ => {}
        }
        body = body.child(heading(title)).child(d::paragraph(summary));
        if let Some(edit) = self.edit.filter(|_| self.pending.is_none()) {
            let label = if edit == Edit::Rename {
                "新名称（包含扩展名）"
            } else {
                "目标文件夹的完整路径"
            };
            body = body
                .child(d::section_title(edit.title(), 1.))
                .child(d::hint(label, cx))
                .child(
                    d::input(&self.value)
                        .aria_label(label)
                        .disabled(!self.idle()),
                );
            if edit != Edit::Rename {
                body = body.child(tool(
                    "destination",
                    "选择目标文件夹",
                    self.idle(),
                    cx,
                    |v, w, cx| v.choose(true, true, w, cx),
                ));
            }
        }
        if let Some(text) = warning {
            body = body.child(d::feedback_row(Tone::Warning, text, 1., cx))
        }
        if self.acting {
            body = body.child(d::hint("正在执行，请等待操作完成…", cx))
        }
        let submitting = self.pending.is_some();
        let destructive = matches!(
            &self.pending,
            Some(
                Intent::Program(Action::End | Action::Restart, _)
                    | Intent::Original(Edit::Recycle, _)
            )
        );
        body = body.child(
            d::actions()
                .justify_end()
                .child(tool(
                    "cancel-confirm",
                    "取消",
                    self.idle(),
                    cx,
                    |v, w, cx| v.back(w, cx),
                ))
                .child(
                    tool("commit", confirm, self.idle(), cx, move |v, w, cx| {
                        if submitting {
                            v.submit(w, cx)
                        } else {
                            v.prepare_file(w, cx)
                        }
                    })
                    .when(destructive, |button| button.danger()),
                ),
        );
        scroll(
            "review",
            d::group()
                .items_center()
                .p(lesportal_ui::design::CARD_PADDING)
                .child(body),
        )
    }
}
