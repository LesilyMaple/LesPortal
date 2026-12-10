use super::{
    Action,
    editor::Editor,
    presentation::{column, hint, row},
};
use crate::model::Source;
use gpui_kit::{
    component::{Disableable, Sizable, checkbox::Checkbox, label::Label},
    prelude::*,
    *,
};
use lesportal_protocol::AppChord;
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

const EXAMPLES: [(&str, &str); 3] = [
    ("回到顶部", "Ctrl+Home"),
    ("关闭当前标签页", "Ctrl+W"),
    ("刷新页面", "Ctrl+R"),
];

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
            manual: false,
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
        if self.pending || self.fields.source != Source::Shortcut || self.recording.is_some() {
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
                                view.fields.chord = ChordInput::from(Some(chord));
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

    pub(super) fn shortcut_form(&self, cx: &mut Context<Self>) -> Div {
        let input = &self.fields.chord;
        let mut examples = row().flex_wrap();
        for (i, (name, keys)) in EXAMPLES.into_iter().enumerate() {
            examples = examples.child(
                self.button(("chord-example", i))
                    .outline()
                    .small()
                    .label(format!("{name} · {keys}"))
                    .tab_stop(true)
                    .disabled(self.pending)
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
        let mut controls = row().flex_wrap();
        if self.embedded.is_some() {
            let capturing = self.recording.is_some();
            controls = controls.child(
                self.button("record-action-chord")
                    .outline()
                    .tab_stop(true)
                    .disabled(self.pending)
                    .track_focus(&self.record_focus)
                    .label(if capturing {
                        "取消录制"
                    } else {
                        "录制组合键"
                    })
                    .on_click(cx.listener(move |view, _, w, cx| {
                        if capturing {
                            view.cancel_chord_recording(cx);
                        } else {
                            view.start_recording(w, cx);
                        }
                    })),
            );
            controls = controls.child(
                self.button("manual-action-chord")
                    .outline()
                    .tab_stop(true)
                    .disabled(self.pending)
                    .label(if input.manual {
                        "收起手动选择"
                    } else {
                        "手动选择"
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.recording = None;
                        view.fields.chord.manual = !view.fields.chord.manual;
                        cx.notify();
                    })),
            );
        }
        let selected = input.value();
        let mut form = column()
            .child(Label::new("发送到当前应用的按键").font_weight(FontWeight::MEDIUM))
            .child(Label::new(match &selected {
                Ok(Some(chord)) => chord.to_string(),
                Ok(None) => "尚未选择按键".to_owned(),
                Err(message) => message.clone(),
            }))
            .child(controls);
        if self.recording.is_some() {
            form = form.child(hint(
                "按下要发送的组合键。按 Esc 可取消录制。发送单独的 Esc 时请手动选择 Escape。",
                cx,
            ));
        }
        if input.manual || self.embedded.is_none() {
            let mut modifiers = row().flex_wrap();
            for (index, label) in ["Ctrl", "Alt", "Shift"].into_iter().enumerate() {
                modifiers = modifiers.child(
                    Checkbox::new(("chord-modifier", index))
                        .label(label)
                        .checked(input.modifiers[index])
                        .tab_stop(true)
                        .disabled(self.pending)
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
            form = form
                .child(modifiers)
                .child(
                    row()
                        .flex_wrap()
                        .child(Label::new("主键"))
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
                        )),
                );
        }
        form.child(Label::new("常用示例").font_weight(FontWeight::MEDIUM))
            .child(examples)
            .child(hint(
                "保存后，在目标应用中通过命令面板、轮盘或触发快捷键调用。",
                cx,
            ))
    }
}
