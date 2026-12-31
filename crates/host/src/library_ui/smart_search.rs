//! The engine remains one ordinary string setting. Preview never invokes the plugin.
use super::plugin_settings_header::Installation;
use super::*;
use crate::{library::GovernanceCommand, main_style};
use gpui_kit::{App, Div, EntityId, component::input::InputEvent};
use lesportal_ui::{design::FeedbackTone, zh};
use url::Url;

const PLUGIN: &str = "org.lesportal.smart-search";
const KEY: &str = "engine";
const EXAMPLE: &str = "https://www.bing.com/search?q={q}";
const SAMPLE: &str = "LesPortal%20UI";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Baidu,
    Bing,
    Google,
    Custom,
}

impl Choice {
    const ALL: [Self; 4] = [Self::Baidu, Self::Bing, Self::Google, Self::Custom];

    // Preserve aliases accepted by plugins/smart-search/src/route.rs.
    fn saved(raw: &str) -> Option<Self> {
        match raw.trim() {
            "" => None,
            s if s == "百度" || s.eq_ignore_ascii_case("baidu") => Some(Self::Baidu),
            s if s == "必应" || s.eq_ignore_ascii_case("bing") => Some(Self::Bing),
            s if s == "谷歌" || s.eq_ignore_ascii_case("google") => Some(Self::Google),
            _ => Some(Self::Custom),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Baidu => zh!("host.searchEngine.baidu"),
            Self::Bing => zh!("host.searchEngine.bing"),
            Self::Google => zh!("host.searchEngine.google"),
            Self::Custom => zh!("host.searchEngine.custom"),
        }
    }

    fn preview(self, custom: &str) -> Result<Url, &'static str> {
        let template = match self {
            Self::Baidu => "https://www.baidu.com/s?wd={q}",
            Self::Bing => EXAMPLE,
            Self::Google => "https://www.google.com/search?q={q}",
            Self::Custom => custom.trim(),
        };
        if template.chars().count() > 2048 {
            return Err(zh!("host.searchEngine.tooLong"));
        }
        let (scheme, rest) = template
            .split_once("://")
            .filter(|(s, _)| s.eq_ignore_ascii_case("https") || s.eq_ignore_ascii_case("http"))
            .ok_or(zh!("host.searchEngine.scheme"))?;
        if template.contains(['\\', '"']) || template.chars().any(char::is_whitespace) {
            return Err(zh!("host.searchEngine.unsafeChars"));
        }
        let (_, suffix) = template
            .split_once("{q}")
            .ok_or(zh!("host.searchEngine.missing"))?;
        if suffix.contains("{q}") {
            return Err(zh!("host.searchEngine.repeated"));
        }
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if host.is_empty() {
            return Err(zh!("host.searchEngine.host"));
        }
        if host.contains("{q}") {
            return Err(zh!("host.searchEngine.position"));
        }
        let invalid = zh!("host.searchEngine.invalid");
        let base = Url::parse(template).map_err(|_| invalid)?;
        if !base.username().is_empty() || base.password().is_some() {
            return Err(zh!("host.searchEngine.credentials"));
        }
        let url = Url::parse(&template.replace("{q}", SAMPLE)).map_err(|_| invalid)?;
        if !url.has_host()
            || !url.scheme().eq_ignore_ascii_case(scheme)
            || base.origin() != url.origin()
        {
            return Err(invalid);
        }
        Ok(url)
    }
}

pub(super) struct Editor {
    target: Installation,
    saved: String,
    choice: Option<Choice>,
    input: Entity<InputState>,
    saving: Option<u64>,
    error: Option<String>,
}

impl Editor {
    fn dirty(&self, cx: &App) -> bool {
        self.choice != Choice::saved(&self.saved)
            || (self.choice == Some(Choice::Custom)
                && self.input.read(cx).value().trim() != self.saved)
    }

    pub(super) fn id(&self) -> EntityId {
        self.input.entity_id()
    }

    pub(super) fn discard_prompt(&self) -> String {
        match Choice::saved(&self.saved) {
            Some(choice) => format!(zh!("host.searchEngine.discard"), choice.label()),
            None => zh!("host.searchEngine.discardEmpty").into(),
        }
    }
}

impl LibraryWindow {
    pub(super) fn sync_search_editor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.package().filter(|p| {
            p.manifest.plugin_id == PLUGIN
                && matches!(p.manifest.settings.as_slice(), [field] if field.key == KEY
                && field.schema.type_name() == "string" && !field.schema.has_sensitive_fields())
        }) else {
            self.search_editor = None;
            return;
        };
        let raw = p
            .settings
            .get(KEY)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if self
            .search_editor
            .as_ref()
            .is_some_and(|e| e.target.represents(p) && e.saved == raw)
        {
            return;
        }
        let target = Installation::new(p);
        let choice = Choice::saved(raw);
        let input = cx.new(|cx| {
            let mut input = InputState::new(w, cx).placeholder(EXAMPLE);
            if choice == Some(Choice::Custom) {
                input.set_value(raw.to_owned(), w, cx);
            }
            input
        });
        cx.subscribe_in(&input, w, |view, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(e) = view.search_editor.as_mut()
                && &e.input == input
                && e.saving.is_none()
            {
                e.error = None;
                cx.notify();
            }
        })
        .detach();
        self.search_editor = Some(Editor {
            target,
            saved: raw.to_owned(),
            choice,
            input,
            saving: None,
            error: None,
        });
    }

    pub(super) fn search_draft(&self, cx: &App) -> Option<&Editor> {
        self.search_editor.as_ref().filter(|e| {
            matches!(&self.page, ShellPage::Plugin(id) if id == PLUGIN)
                && e.target.matches(self)
                && e.dirty(cx)
        })
    }

    fn search_editable(&self, id: EntityId) -> bool {
        !self.state.activity.closing
            && !self.saving_form()
            && self.search_editor.as_ref().is_some_and(|e| {
                e.id() == id
                    && e.saving.is_none()
                    && e.target
                        .current(self)
                        .is_some_and(|p| self.settings_blocked_reason(p).is_none())
            })
    }

    fn submit_search(&mut self, id: EntityId, cx: &mut Context<Self>) {
        if self.pending.is_some() || !self.search_editable(id) {
            return;
        }
        let Some(e) = self.search_draft(cx) else {
            return;
        };
        let Some(choice) = e.choice else { return };
        let text = e.input.read(cx).value();
        if choice.preview(&text).is_err() {
            return;
        }
        let Some(p) = e.target.current(self) else {
            return;
        };
        let value = Value::String(
            if choice == Choice::Custom {
                text.trim()
            } else {
                choice.label()
            }
            .to_owned(),
        );
        let result = p.manifest.settings[0]
            .schema
            .validate(&value)
            .map_err(|_| zh!("host.governance.changedSetting").to_owned())
            .map(|()| {
                Command::Governance(GovernanceCommand::SaveSetting {
                    plugin: PLUGIN.to_owned(),
                    hash: p.content_hash.clone(),
                    source: p.source.clone(),
                    key: KEY.to_owned(),
                    value,
                })
            })
            .and_then(|command| self.send_form(command, cx));
        if let Some(editor) = &mut self.search_editor {
            match result {
                Ok(id) => {
                    editor.saving = Some(id);
                    editor.error = None;
                }
                Err(err) => editor.error = Some(err),
            }
            cx.notify();
        }
    }

    pub(super) fn settle_search_editor(&mut self) {
        let Some(e) = self.search_editor.as_ref() else {
            return;
        };
        if !e.target.matches(self) {
            self.search_editor = None;
            return;
        }
        let Some(result) = e.saving.and_then(|id| self.form_result(id)) else {
            return;
        };
        if let Err(message) = result
            && let Some(e) = self.search_editor.as_mut()
        {
            e.saving = None;
            e.error = Some(message);
        } else {
            self.search_editor = None;
        }
    }

    fn search_custom_field(
        &self,
        e: &Editor,
        disabled: bool,
        error: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = e.id();
        let scale = self.manager.text_scale;
        let input = e.input.clone();
        let address = zh!("host.searchEngine.address");
        let example = main_style::button("search-engine-example")
            .ghost()
            .label(zh!("host.searchEngine.fill"))
            .tooltip(zh!("host.searchEngine.fillTip"))
            .disabled(disabled || &*input.read(cx).value() == EXAMPLE)
            .on_click(cx.listener(move |v, _, w, cx| {
                if v.search_editable(id) {
                    input.update(cx, |field, cx| field.replace_all(EXAMPLE, w, cx));
                }
            }));
        design::compact_field()
            .child(
                design::form_row()
                    .flex_wrap()
                    .child(design::medium_body(Label::new(address), scale))
                    .child(example),
            )
            .child(
                main_style::input(&e.input)
                    .aria_label(address)
                    .disabled(disabled),
            )
            .map(|field| match error {
                Some(message) => field.child(design::feedback_row(
                    FeedbackTone::Error,
                    message,
                    scale,
                    cx,
                )),
                None => field.child(design::muted(zh!("host.searchEngine.hint"), scale, cx)),
            })
    }

    pub(super) fn search_settings(
        &self,
        p: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let e = self
            .search_editor
            .as_ref()
            .filter(|e| e.target.represents(p))?;
        let id = e.id();
        let scale = self.manager.text_scale;
        let blocked = self.settings_blocked_reason(p);
        let disabled = !self.search_editable(id);
        let dirty = e.dirty(cx);
        let custom = e.input.read(cx).value();
        let preview = e.choice.map(|choice| choice.preview(&custom)).transpose();
        let can_save =
            dirty && !disabled && self.pending.is_none() && matches!(preview, Ok(Some(_)));
        let saved = Choice::saved(&e.saved)
            .map(|c| format!(zh!("host.searchEngine.saved"), c.label()))
            .unwrap_or_else(|| zh!("host.governance.unset").into());
        let heading = design::compact_field()
            .child(
                design::form_row()
                    .flex_wrap()
                    .child(design::card_title(
                        Label::new(zh!("host.searchEngine.title")),
                        scale,
                    ))
                    .child(design::muted(saved, scale, cx)),
            )
            .child(design::muted(zh!("host.searchEngine.usage"), scale, cx));
        let options = design::radio_group("search-engine")
            .selected_index(Choice::ALL.iter().position(|c| Some(*c) == e.choice))
            .children(Choice::ALL.iter().map(|c| {
                design::radio_with_disabled(c.label(), c.label(), scale, disabled)
                    .py(design::ROW_PADDING_Y)
                    .px(design::ROW_PADDING_X)
            }))
            .disabled(disabled)
            .on_change(cx.listener(move |view, index: &usize, _, cx| {
                if view.search_editable(id)
                    && let Some(&choice) = Choice::ALL.get(*index)
                    && let Some(editor) = &mut view.search_editor
                    && editor.choice != Some(choice)
                {
                    editor.choice = Some(choice);
                    editor.error = None;
                    cx.notify();
                }
            }));
        let mut card = self
            .surfaces
            .card(cx)
            .children(blocked.map(|reason| design::muted(reason, scale, cx)))
            .children(
                p.unavailable_settings
                    .iter()
                    .map(|line| design::muted(line.clone(), scale, cx)),
            )
            .child(options);
        if e.choice == Some(Choice::Custom) {
            let error = preview
                .as_ref()
                .err()
                .copied()
                .filter(|_| !custom.is_empty());
            card = card.child(self.search_custom_field(e, disabled, error, cx));
        }
        if let Ok(Some(url)) = preview {
            let address = design::code_text(Label::new(url.to_string()), scale)
                .min_w_0()
                .whitespace_normal()
                .highlights(SAMPLE);
            card = card.child(
                design::compact_field()
                    .child(
                        design::actions()
                            .child(design::emphasized_auxiliary(
                                Label::new(zh!("host.searchEngine.preview")),
                                scale,
                            ))
                            .child(design::muted(zh!("host.searchEngine.example"), scale, cx)),
                    )
                    .child(address),
            );
        }
        let note = if let Some(feedback) =
            design::save_feedback(e.saving.is_some(), e.error.as_deref(), scale, cx)
        {
            feedback
        } else if !dirty && let Some(receipt) = self.setting_feedback(p, KEY, cx) {
            design::compact_field()
                .child(receipt)
                .when(self.state.sessions.contains_key(PLUGIN), |d| {
                    d.child(design::muted(zh!("host.searchEngine.restart"), scale, cx))
                })
        } else {
            let hint = if dirty {
                zh!("host.searchEngine.dirty")
            } else if e.choice.is_none() {
                zh!("host.searchEngine.choose")
            } else {
                zh!("host.searchEngine.next")
            };
            design::feedback_row(FeedbackTone::Information, hint, scale, cx)
        };
        let buttons = design::actions()
            .child(
                main_style::button("search-engine-restore")
                    .outline()
                    .label(zh!("host.searchEngine.restore"))
                    .disabled(!dirty || e.saving.is_some())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.search_draft(cx)
                            .is_some_and(|d| d.id() == id && d.saving.is_none())
                        {
                            v.search_editor = None;
                            cx.notify();
                        }
                    })),
            )
            .child(
                main_style::button("search-engine-save")
                    .primary()
                    .label(zh!("host.governance.save"))
                    .disabled(!can_save)
                    .on_click(cx.listener(move |v, _, _, cx| v.submit_search(id, cx))),
            );
        let footer = design::divided_group(cx)
            .child(design::form_row().flex_wrap().child(note).child(buttons));
        Some(design::group().child(heading).child(card.child(footer)))
    }
}
