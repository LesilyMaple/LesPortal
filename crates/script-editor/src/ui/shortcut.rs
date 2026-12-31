use super::{Action, editor::Editor};
use crate::model::Source;
use gpui_kit::{
    component::{Selectable, Sizable, button::ButtonVariants, label::Label},
    prelude::*,
    *,
};
use lesportal_protocol::AppChord;
use lesportal_ui::design::{self, Disableable, field as column, hint, inline_row as row};
use std::{any::Any, rc::Rc};

type Outcome = Result<Option<String>, String>;
/// Dropping the guard immediately ends capture on the original Host window.
pub type ChordRecorder =
    Rc<dyn Fn(&Window) -> Result<(Box<dyn Any>, async_channel::Receiver<Outcome>), String>>;

pub(super) struct Recording {
    _guard: Box<dyn Any>,
    _blur: Subscription,
    _activation: Subscription,
    _result: Task<()>,
}

const EXAMPLES: [(&str, &str); 5] = [
    ("回到顶部", "Ctrl+Home"),
    ("关闭当前标签页", "Ctrl+W"),
    ("刷新页面", "Ctrl+R"),
    ("开始菜单", "Win"),
    ("切换窗口", "Alt+Tab"),
];

/// These are the keys sent to the foreground app, independent of the Host binding.
pub(super) fn chord_caps(chord: &str, large: bool, scale: f32, cx: &App) -> Div {
    let mut caps = if large {
        design::actions()
    } else {
        design::filters()
    };
    for (index, key) in chord.split('+').enumerate() {
        // Keep AppChord's canonical spelling, including standalone Win and named OEM keys.
        let cap = design::keycap(
            Keystroke {
                key: key.to_owned(),
                ..Default::default()
            },
            large,
            scale,
            cx,
        );
        caps = if large && index != 0 {
            caps.child(row().child(design::body(hint("+", cx), scale)).child(cap))
        } else {
            caps.child(cap)
        };
    }
    caps
}

#[derive(Default)]
pub(super) struct ChordInput {
    key: Option<u16>,
    modifiers: [bool; 3],
    manual: bool,
}

impl From<Option<AppChord>> for ChordInput {
    fn from(chord: Option<AppChord>) -> Self {
        let Some(chord) = chord else {
            return Self::default();
        };
        Self {
            key: Some(chord.vk()),
            modifiers: [chord.ctrl(), chord.alt(), chord.shift()],
            ..Self::default()
        }
    }
}

impl ChordInput {
    pub(super) fn value(&self) -> Result<Option<AppChord>, String> {
        let [ctrl, alt, shift] = self.modifiers;
        self.key
            .map(|key| AppChord::new(key, ctrl, alt, shift))
            .transpose()
    }

    pub(super) fn incomplete(&self) -> bool {
        (self.key.is_none() && self.modifiers.contains(&true)) || self.value().is_err()
    }
}

impl Editor {
    pub(super) fn selected_chord(&self) -> Result<Option<AppChord>, String> {
        let chord = self.fields.chord.value()?;
        if chord.is_some_and(AppChord::is_system_key)
            && self
                .embedded
                .as_ref()
                .is_some_and(|e| !e.hooks.supports_system_keys)
        {
            return Err("请升级脚本动作插件后再保存 Win 或 Alt+Tab。".into());
        }
        Ok(chord)
    }

    pub fn cancel_chord_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            cx.notify();
        }
    }

    fn capture_failed(&mut self, message: String) {
        self.notice = message;
        let _ = self.tx.send(Action::Report(
            self.execution.clone(),
            "CHORD_CAPTURE_FAILED".into(),
            None,
        ));
    }

    fn start_recording(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.embedded.as_ref() else {
            return;
        };
        if self.pending() || self.fields.source != Source::Shortcut || self.recording.is_some() {
            return;
        }
        self.record_focus.focus(w, cx);
        let (guard, receiver) = match (e.hooks.record_chord)(w) {
            Ok(capture) => capture,
            Err(message) => {
                self.capture_failed(message);
                cx.notify();
                return;
            }
        };
        let focus = self.record_focus.clone();
        let blur = cx.on_blur(&focus, w, |view, _, cx| view.cancel_chord_recording(cx));
        let activation = cx.observe_window_activation(w, |view, window, cx| {
            if !window.is_window_active() {
                view.cancel_chord_recording(cx);
            }
        });
        let result = cx.spawn_in(w, async move |view, cx| {
            let outcome = receiver
                .recv()
                .await
                .unwrap_or_else(|_| Err("录制已断开，可重新录制或手动选择。".into()));
            let _ = cx.update(|w, app| {
                view.update(app, |view, cx| {
                    view.recording = None;
                    if view.fields.source == Source::Shortcut
                        && focus.is_focused(w)
                        && w.is_window_active()
                    {
                        match outcome
                            .and_then(|name| name.map(|s| s.parse::<AppChord>()).transpose())
                        {
                            Ok(Some(chord)) => {
                                view.fields.chord = ChordInput {
                                    manual: view.fields.chord.manual,
                                    ..ChordInput::from(Some(chord))
                                };
                                view.notice.clear();
                            }
                            Ok(None) => {}
                            Err(message) => view.capture_failed(message),
                        }
                    }
                    cx.notify();
                })
            });
        });
        self.recording = Some(Recording {
            _guard: guard,
            _blur: blur,
            _activation: activation,
            _result: result,
        });
        self.notice.clear();
        cx.notify();
    }

    fn chord_examples(&self, cx: &mut Context<Self>) -> Div {
        let mut examples = design::actions();
        for (i, (name, keys)) in EXAMPLES.into_iter().enumerate() {
            examples = examples.child(
                self.button(("chord-example", i))
                    .outline()
                    .small()
                    .label(format!("{name} · {keys}"))
                    .tab_stop(true)
                    .disabled(self.pending())
                    .on_click(cx.listener(move |view, _, w, cx| {
                        if let Ok(chord) = keys.parse::<AppChord>() {
                            view.recording = None;
                            view.fields.chord = ChordInput::from(Some(chord));
                            let current = view.fields.name.read(cx).value();
                            if current.trim().is_empty()
                                || EXAMPLES.iter().any(|(sample, _)| *sample == current.trim())
                            {
                                view.fields
                                    .name
                                    .update(cx, |v, cx| v.set_value(name, w, cx));
                            }
                            view.notice.clear();
                            cx.notify();
                        }
                    })),
            );
        }
        examples
    }

    fn chord_preview(&self, cx: &mut Context<Self>) -> Div {
        let input = &self.fields.chord;
        let Some(embedded) = &self.embedded else {
            return column()
                .child(design::field_label("发送的按键"))
                .child(Label::new(match self.selected_chord() {
                    Ok(Some(chord)) => chord.to_string(),
                    Ok(None) => "请选择要发送的按键。".to_owned(),
                    Err(message) => message,
                }));
        };
        let scale = embedded.text_scale;
        let capturing = self.recording.is_some();
        let value = match self.selected_chord() {
            Ok(Some(chord)) => chord_caps(&chord.to_string(), true, scale, cx),
            Ok(None) => row().child(design::error("请选择要发送的按键。", scale, cx)),
            Err(message) => row().child(design::error(message, scale, cx)),
        };
        // Keep even a wrapped chord in the layout for the duration of capture.
        let preview = row()
            .relative()
            .flex_1()
            .flex_basis(px(200.) * scale)
            .max_w_full()
            .min_h((design::TARGET_HEIGHT.pixels() + design::COMPACT_INSET.pixels()) * scale)
            .child(value.w_full().when(capturing, |value| value.invisible()))
            .when(capturing, |preview| {
                preview.child(
                    row()
                        .absolute()
                        .inset_0()
                        .child(design::section_title("请按下组合键，Esc 取消", scale)),
                )
            });
        let controls = design::actions()
            .ml_auto()
            .max_w_full()
            .justify_end()
            .child(
                self.button("record-action-chord")
                    .outline()
                    .tab_stop(true)
                    .disabled(self.pending())
                    .track_focus(&self.record_focus)
                    .label(if capturing {
                        "取消录制"
                    } else if input.key.is_some() {
                        "重新录制"
                    } else {
                        "录制按键"
                    })
                    .on_click(cx.listener(move |view, _, w, cx| {
                        if capturing {
                            view.cancel_chord_recording(cx);
                        } else {
                            view.start_recording(w, cx);
                        }
                    })),
            )
            .child(
                self.button("manual-action-chord")
                    .ghost()
                    .selected(input.manual)
                    .toggled(input.manual)
                    .tab_stop(true)
                    .disabled(self.pending())
                    .label(if input.manual {
                        "收起手动选择"
                    } else {
                        "手动选择"
                    })
                    .when(capturing, |button| {
                        button.tooltip("要发送 Esc，请在「手动选择」中选 Escape。")
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.recording = None;
                        view.fields.chord.manual = !view.fields.chord.manual;
                        cx.notify();
                    })),
            );
        design::group().child(
            design::actions()
                .gap_x(design::space::LG)
                .gap_y(design::GROUP_GAP)
                .child(preview)
                .child(controls),
        )
    }

    pub(super) fn shortcut_form(&self, cx: &mut Context<Self>) -> Div {
        let input = &self.fields.chord;
        let mut form = self.chord_preview(cx);
        if input.manual || self.embedded.is_none() {
            let mut modifiers = design::actions();
            for (index, label) in ["Ctrl", "Alt", "Shift"].into_iter().enumerate() {
                modifiers = modifiers.child(
                    design::checkbox(("chord-modifier", index))
                        .label(label)
                        .checked(input.modifiers[index])
                        .tab_stop(true)
                        .disabled(self.pending())
                        .on_change(cx.listener(move |view, enabled, _, cx| {
                            view.recording = None;
                            view.fields.chord.modifiers[index] = *enabled;
                            view.notice.clear();
                            cx.notify();
                        })),
                );
            }
            let (keys, names): (Vec<u16>, Vec<String>) = AppChord::keys().unzip();
            let selected = input
                .key
                .and_then(|key| keys.iter().position(|k| *k == key));
            let label = selected
                .map(|i| names[i].clone())
                .unwrap_or_else(|| "选择主键".into());
            let key_field =
                design::actions()
                    .child(design::field_label("主键"))
                    .child(self.choose(
                        "select-action-key",
                        label,
                        names,
                        selected,
                        cx,
                        move |view, i, _, _| {
                            view.recording = None;
                            view.fields.chord.key = Some(keys[i]);
                            view.notice.clear();
                        },
                    ));
            form = if self.embedded.is_some() {
                form.child(
                    design::actions()
                        .gap(design::space::LG)
                        .child(modifiers)
                        .child(key_field),
                )
            } else {
                form.child(modifiers).child(key_field)
            };
        }
        if self.embedded.is_none() {
            return form
                .child(design::field_label("常用示例"))
                .child(self.chord_examples(cx));
        }
        form
    }
}
