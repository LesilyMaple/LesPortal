use super::*;
use lesportal_protocol::{Schema, parse_json};
use lesportal_ui::design;
use serde_json::Map;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum EditMode {
    Parameters,
    Rename,
}

#[derive(Clone, Copy, PartialEq)]
enum FieldMode {
    Value,
    Omitted,
    Null,
}

struct Field {
    key: String,
    contextual: bool,
    schema: Schema,
    input: TextEntry,
    mode: FieldMode,
}

fn parse_field_value(name: &str, schema: &Schema, text: &str) -> Result<Value, String> {
    if text.is_empty() && schema.required && schema.type_name() != "string" {
        return Err(format!(lesportal_ui::zh!("form.missingField"), name = name));
    }
    if text.len() > lesportal_protocol::MAX_FRAME_BYTES {
        return Err(format!(lesportal_ui::zh!("form.tooLong"), name = name));
    }
    match schema.type_name() {
        "string" => Ok(Value::String(text.to_owned())),
        "boolean" => match text.trim() {
            "true" | lesportal_ui::zh!("form.yes") => Ok(Value::Bool(true)),
            "false" | lesportal_ui::zh!("form.no") => Ok(Value::Bool(false)),
            _ => Err(format!(lesportal_ui::zh!("form.expectsBool"), name = name)),
        },
        _ => parse_json(text.trim().as_bytes()).map_err(|_| {
            format!(
                lesportal_ui::zh!("form.expectsType"),
                type_label(schema),
                name = name
            )
        }),
    }
}

pub(super) struct Editor {
    target: Choice,
    title: String,
    mode: EditMode,
    fields: Vec<Field>,
    base: Map<String, Value>,
    schema: Schema,
    name: Option<Entity<InputState>>,
    back_focus: gpui_kit::FocusHandle,
}

impl Editor {
    fn name_input(&self) -> Option<&Entity<InputState>> {
        // Keep the draft name while an optional private field is in use.
        self.name.as_ref().filter(|_| {
            self.fields
                .iter()
                .all(|f| f.mode == FieldMode::Omitted || f.schema.accepts_public_value())
        })
    }

    pub(super) fn inputs(&self) -> impl Iterator<Item = TextEntry> + '_ {
        self.fields
            .iter()
            .filter(|f| f.mode == FieldMode::Value)
            .map(|f| f.input.clone())
            .chain(self.name_input().cloned().map(TextEntry::line))
    }

    fn parameters(&self, run: bool, cx: &App) -> Result<Value, String> {
        let mut object = self.base.clone();
        for field in &self.fields {
            let name = &field.key;
            let value = match field.mode {
                FieldMode::Omitted => {
                    object.remove(name);
                    continue;
                }
                FieldMode::Null => Value::Null,
                FieldMode::Value => {
                    let text = field.input.value(cx);
                    if text.is_empty() && run && field.contextual {
                        continue;
                    }
                    parse_field_value(name, &field.schema, &text)?
                }
            };
            field
                .schema
                .validate(&value)
                .map_err(|e| format!(lesportal_ui::zh!("form.fieldInvalid"), name = name, e = e))?;
            object.insert(name.clone(), value);
        }
        let value = Value::Object(object);
        // On invocation the service fills any omitted context fields, then validates the whole input.
        if !run {
            self.schema
                .validate(&value)
                .map_err(|e| format!(lesportal_ui::zh!("form.invalid"), e = e))?;
        }
        Ok(value)
    }
    pub(super) fn heading(&self) -> String {
        let label = match self.mode {
            EditMode::Parameters => lesportal_ui::zh!("form.parameters"),
            EditMode::Rename => lesportal_ui::zh!("palette.rename"),
        };
        format!("{label} · {}", self.title)
    }

    pub(super) fn view(&self, busy: bool, cx: &mut Context<Palette>) -> ScrollContainer {
        let mut body = design::field();
        let name = self.name_input();
        if self.mode == EditMode::Parameters {
            for (idx, f) in self.fields.iter().enumerate() {
                let requirement = if f.schema.required {
                    lesportal_ui::zh!("form.required")
                } else {
                    lesportal_ui::zh!("form.optional")
                };
                let mut field = design::compact_field().id(("parameter-field", idx)).child(
                    Label::new(format!(
                        "{} · {} · {requirement}",
                        f.key,
                        type_label(&f.schema)
                    ))
                    .map(|text| design::caption(text, 1.)),
                );
                if f.contextual {
                    let hint = if name.is_some() && f.schema.accepts_public_value() {
                        lesportal_ui::zh!("form.contextHint")
                    } else {
                        lesportal_ui::zh!("form.runContextHint")
                    };
                    field = field.child(design::hint(hint, cx));
                }
                if f.schema.nullable() || !f.schema.required {
                    let mut choices = design::filters();
                    for (mode, label) in [
                        (FieldMode::Value, lesportal_ui::zh!("form.enter")),
                        (FieldMode::Omitted, lesportal_ui::zh!("form.omit")),
                        (FieldMode::Null, lesportal_ui::zh!("form.null")),
                    ] {
                        if (mode == FieldMode::Null && !f.schema.nullable())
                            || (mode == FieldMode::Omitted && f.schema.required)
                        {
                            continue;
                        }
                        choices = choices.child(
                            design::option_button(
                                format!("field-mode-{idx}-{label}"),
                                f.mode == mode,
                                cx,
                            )
                            .label(label)
                            .disabled(busy)
                            .on_click(cx.listener(
                                move |p, _, w, cx| {
                                    if let Some(f) =
                                        p.editor.as_mut().and_then(|e| e.fields.get_mut(idx))
                                    {
                                        f.mode = mode;
                                        if mode == FieldMode::Value {
                                            f.input.focus_handle(cx).focus(w, cx);
                                        }
                                    }
                                    cx.notify();
                                },
                            )),
                        );
                    }
                    field = field.child(choices);
                }
                if f.mode == FieldMode::Value {
                    field = field.child(f.input.control(f.key.clone(), true, busy, None));
                }
                body = body.child(field);
            }
        }
        let mut controls = design::actions();
        if self.mode == EditMode::Parameters {
            controls = controls.child(
                lesportal_ui::design::window_button("execute-fields")
                    .primary()
                    .label(lesportal_ui::zh!("form.run"))
                    .disabled(busy)
                    .on_click(cx.listener(|p, _, w, cx| p.finish_editor(true, w, cx))),
            );
        }
        if let Some(name) = name {
            let name_label = match self.mode {
                EditMode::Parameters => lesportal_ui::zh!("form.saveAsName"),
                EditMode::Rename => lesportal_ui::zh!("form.name"),
            };
            body = body
                .child(design::caption(Label::new(name_label), 1.))
                .child(design::input(name).aria_label(name_label).disabled(busy));
            controls = controls.child(
                design::window_button("save-fields")
                    .outline()
                    .label(match self.mode {
                        EditMode::Parameters => lesportal_ui::zh!("form.saveAs"),
                        EditMode::Rename => lesportal_ui::zh!("form.saveName"),
                    })
                    .disabled(busy)
                    .on_click(cx.listener(|p, _, w, cx| p.finish_editor(false, w, cx))),
            );
        }
        let body = body.child(
            controls.child(
                design::window_button("cancel-fields")
                    .track_focus(&self.back_focus)
                    .text()
                    .h(design::COMPACT_HEIGHT)
                    .px(lesportal_ui::design::COMPACT_INSET)
                    .icon(lesportal_ui::kit_icon(
                        gpui_kit::assets::IconName::ArrowLeft,
                    ))
                    .label(lesportal_ui::zh!("form.back"))
                    .disabled(busy)
                    .on_click(cx.listener(|p, _, w, cx| {
                        p.error = None;
                        p.leave_editor(w, cx);
                        cx.notify();
                    })),
            ),
        );
        ScrollContainer::vertical(div().id("parameter-form").flex_1().min_h_0().child(body))
            .with_subtle_scrollbar()
    }
}

fn type_label(s: &Schema) -> &'static str {
    match s.type_name() {
        "string" => lesportal_ui::zh!("form.string"),
        "integer" => lesportal_ui::zh!("form.integer"),
        "number" => lesportal_ui::zh!("form.number"),
        "boolean" => lesportal_ui::zh!("form.boolean"),
        "object" => lesportal_ui::zh!("form.object"),
        "array" => lesportal_ui::zh!("form.array"),
        _ => "JSON",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn required_string_field_preserves_an_allowed_empty_value() {
        let field: Schema =
            serde_json::from_value(json!({"type":"string", "required":true})).unwrap();
        let value = parse_field_value("text", &field, "").unwrap();
        assert_eq!(value, json!(""));
        assert!(field.validate(&value).is_ok());

        let nonempty: Schema =
            serde_json::from_value(json!({"type":"string", "required":true, "minLength":1}))
                .unwrap();
        assert!(
            nonempty
                .validate(&parse_field_value("text", &nonempty, "").unwrap())
                .is_err()
        );
        let integer: Schema =
            serde_json::from_value(json!({"type":"integer", "required":true})).unwrap();
        assert!(parse_field_value("count", &integer, "").is_err());
    }
}

impl Palette {
    pub(super) fn open_editor(&mut self, mode: EditMode, w: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.current() else {
            self.stale(cx);
            return;
        };
        let choice = c.choice();
        if choice.id.is_script() {
            self.error = Some("请在脚本管理窗口中编辑此脚本。".into());
            cx.notify();
            return;
        }
        let e = &c.entry;
        let Some(action) = self.action_definition(&choice.id) else {
            self.stale(cx);
            return;
        };
        let show_name = match mode {
            EditMode::Rename => true,
            EditMode::Parameters => {
                let Some(form) = ParameterForm::for_action(action).filter(|form| form.has_fields)
                else {
                    self.stale(cx);
                    return;
                };
                form.can_save
            }
        };
        let schema = action.input.clone();
        let mut fields = vec![];
        let Ok(input) = self.state.panel_input(&choice.id) else {
            self.stale(cx);
            return;
        };
        let mut base = input.as_object().cloned().unwrap_or_default();
        if c.use_query
            && let Some(field) = &e.palette_text_field
        {
            base.insert(
                field.clone(),
                Value::String(String::from(self.query.query_text(cx))),
            );
        }
        let title = c.row_title();
        if mode == EditMode::Parameters {
            for (key, property) in schema.properties() {
                let value = base.remove(key);
                let contextual = action.context_inputs.values().any(|f| f == key);
                let field_mode = match &value {
                    Some(Value::Null) if property.nullable() => FieldMode::Null,
                    // Empty contextual text is omitted on a one-off invocation.
                    None if !show_name
                        && contextual
                        && e.palette_text_field.as_ref() == Some(key) =>
                    {
                        FieldMode::Value
                    }
                    None if !property.required => FieldMode::Omitted,
                    _ => FieldMode::Value,
                };
                let text = match value {
                    Some(Value::String(t)) => t,
                    Some(Value::Null) | None => String::new(),
                    Some(v) => v.to_string(),
                };
                let input = if e.palette_text_field.as_ref() == Some(key)
                    || (property.type_name() == "string"
                        && !property.has_sensitive_fields()
                        && text.contains(['\r', '\n']))
                {
                    TextEntry::plain(&text, type_label(property), w, cx)
                } else {
                    TextEntry::line(cx.new(|cx| {
                        InputState::new(w, cx)
                            .masked(property.has_sensitive_fields())
                            .placeholder(type_label(property))
                            .default_value(text)
                    }))
                };
                fields.push(Field {
                    key: key.clone(),
                    contextual,
                    schema: property.clone(),
                    input,
                    mode: field_mode,
                });
            }
        }
        let name = show_name.then(|| {
            cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(lesportal_ui::zh!("form.namePlaceholder"))
                    .default_value(match mode {
                        EditMode::Rename => title.clone(),
                        EditMode::Parameters => String::new(),
                    })
            })
        });
        let editor = Editor {
            target: choice,
            title,
            mode,
            fields,
            base,
            schema,
            name,
            back_focus: self.cancel_focus.clone(),
        };
        let focus = editor
            .inputs()
            .next()
            .map(|input| input.focus_handle(cx))
            .unwrap_or_else(|| self.cancel_focus.clone());
        focus.focus(w, cx);
        self.error = None;
        self.menu = None;
        self.editor = Some(editor);
        cx.notify();
    }
    fn finish_editor(&mut self, run: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = &self.editor else {
            return;
        };
        let choice = e.target.clone();
        if self.candidate(&choice).is_none() {
            self.stale(cx);
            return;
        }
        let name = if run {
            String::new()
        } else {
            let Some(name) = e.name_input() else {
                return;
            };
            name.read(cx).value().trim().to_owned()
        };
        let target = choice.id.clone();
        if !run && name.is_empty() {
            self.error = Some(lesportal_ui::zh!("form.missingName").into());
            cx.notify();
            return;
        }
        if e.mode == EditMode::Rename {
            self.mutate(
                |r| PanelCommand::Rename {
                    target,
                    name,
                    reply: Some(r),
                },
                w,
                cx,
            );
            return;
        }
        match e.parameters(run, cx) {
            Ok(input) if run => self.submit(choice, Some(input), w, cx),
            Ok(input) => self.mutate(
                |r| PanelCommand::Save {
                    target,
                    contract: choice.contract,
                    name,
                    input,
                    reply: Some(r),
                },
                w,
                cx,
            ),
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }
}
