use super::*;
use lesportal_protocol::{Schema, parse_json};
use serde_json::Map;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum EditMode {
    Parameters,
    Rename,
    Bind,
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
    name: Entity<InputState>,
}

impl Editor {
    pub(super) fn inputs(&self) -> impl Iterator<Item = TextEntry> + '_ {
        self.fields
            .iter()
            .map(|f| f.input.clone())
            .chain(std::iter::once(TextEntry::line(self.name.clone())))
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
    pub(super) fn view(&self, busy: bool, cx: &mut Context<Palette>) -> ScrollContainer {
        let label = match self.mode {
            EditMode::Parameters => lesportal_ui::zh!("form.parameters"),
            EditMode::Rename => lesportal_ui::zh!("palette.rename"),
            EditMode::Bind => lesportal_ui::zh!("palette.bind"),
        };
        let mut body = div()
            .id("parameter-form")
            .flex_grow(1.)
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap_2()
            .child(Label::new(format!("{label} · {}", self.title)).text_lg());
        if self.mode == EditMode::Parameters {
            for (idx, f) in self.fields.iter().enumerate() {
                let requirement = if f.schema.required {
                    lesportal_ui::zh!("form.required")
                } else {
                    lesportal_ui::zh!("form.optional")
                };
                let mut field = div()
                    .id(("parameter-field", idx))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        Label::new(format!(
                            "{} · {} · {requirement}",
                            f.key,
                            type_label(&f.schema)
                        ))
                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
                    );
                if f.contextual {
                    field = field.child(
                        Label::new(lesportal_ui::zh!("form.contextHint"))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    );
                }
                if f.schema.nullable() || !f.schema.required {
                    let mut choices = div().flex().flex_wrap().gap_1();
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
                            Button::new(format!("field-mode-{idx}-{label}"))
                                .ghost()
                                .label(label)
                                .selected(f.mode == mode)
                                .toggled(f.mode == mode)
                                .disabled(busy)
                                .on_click(cx.listener(move |p, _, w, cx| {
                                    if let Some(f) =
                                        p.editor.as_mut().and_then(|e| e.fields.get_mut(idx))
                                    {
                                        f.mode = mode;
                                        if mode == FieldMode::Value {
                                            f.input.focus_handle(cx).focus(w, cx);
                                        }
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    field = field.child(choices);
                }
                if f.mode == FieldMode::Value {
                    field = field.child(f.input.control(f.key.clone(), true, busy, |input| input));
                }
                body = body.child(field);
            }
            if self.fields.is_empty() {
                body = body.child(
                    Label::new(lesportal_ui::zh!("form.noFields"))
                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
                );
            }
        }
        let name_label = match self.mode {
            EditMode::Parameters => lesportal_ui::zh!("form.saveAsName"),
            EditMode::Rename => lesportal_ui::zh!("form.name"),
            EditMode::Bind => lesportal_ui::zh!("form.chord"),
        };
        body = body
            .child(Label::new(name_label).text_size(lesportal_ui::SECONDARY_TEXT_SIZE))
            .child(Input::new(&self.name).aria_label(name_label).disabled(busy));
        let mut controls = div().flex().flex_wrap().gap_2();
        if self.mode == EditMode::Parameters {
            controls = controls.child(
                Button::new("execute-fields")
                    .primary()
                    .label(lesportal_ui::zh!("form.run"))
                    .disabled(busy)
                    .on_click(cx.listener(|p, _, w, cx| p.finish_editor(true, w, cx))),
            );
        }
        let body = body.child(
            controls
                .child(
                    Button::new("save-fields")
                        .outline()
                        .label(match self.mode {
                            EditMode::Parameters => lesportal_ui::zh!("form.saveAs"),
                            EditMode::Rename => lesportal_ui::zh!("form.saveName"),
                            EditMode::Bind => lesportal_ui::zh!("form.saveBinding"),
                        })
                        .disabled(busy)
                        .on_click(cx.listener(|p, _, w, cx| p.finish_editor(false, w, cx))),
                )
                .child(
                    Button::new("cancel-fields")
                        .ghost()
                        .label(lesportal_ui::zh!("form.back"))
                        .disabled(busy)
                        .on_click(cx.listener(|p, _, w, cx| {
                            p.error = None;
                            p.leave_editor(w, cx);
                            cx.notify();
                        })),
                ),
        );
        ScrollContainer::vertical(body)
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
        if choice.id.is_script() && matches!(mode, EditMode::Rename | EditMode::Parameters) {
            self.error = Some("请在脚本管理窗口中编辑此脚本。".into());
            cx.notify();
            return;
        }
        let e = &c.entry;
        let Some(action) = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == choice.id.plugin)
            .and_then(|p| {
                p.manifest
                    .actions
                    .iter()
                    .find(|a| a.action_id == choice.id.action)
            })
        else {
            self.stale(cx);
            return;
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
                Value::String(self.query.value(cx).to_string()),
            );
        }
        let title = c.row_title();
        if mode == EditMode::Parameters {
            for (key, property) in schema.properties() {
                let value = base.remove(key);
                let field_mode = match &value {
                    Some(Value::Null) if property.nullable() => FieldMode::Null,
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
                    contextual: action.context_inputs.values().any(|f| f == key),
                    schema: property.clone(),
                    input,
                    mode: field_mode,
                });
            }
        }
        let initial = match mode {
            EditMode::Rename => title.clone(),
            EditMode::Bind => self
                .state
                .activity
                .bindings
                .iter()
                .find(|b| {
                    b.plugin == choice.id.plugin
                        && b.action == choice.id.action
                        && b.config == choice.id.config
                })
                .map(|b| b.key.clone())
                .unwrap_or_default(),
            EditMode::Parameters => String::new(),
        };
        let placeholder = if mode == EditMode::Bind {
            "Ctrl+Alt+J"
        } else {
            lesportal_ui::zh!("form.namePlaceholder")
        };
        let name = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder(placeholder)
                .default_value(initial)
        });
        let focus = fields
            .iter()
            .find(|f| f.mode == FieldMode::Value)
            .map(|f| f.input.focus_handle(cx))
            .unwrap_or_else(|| name.read(cx).focus_handle(cx));
        focus.focus(w, cx);
        self.error = None;
        self.menu = None;
        self.editor = Some(Editor {
            target: choice,
            title,
            mode,
            fields,
            base,
            schema,
            name,
        });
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
        let name = e.name.read(cx).value().trim().to_owned();
        let target = choice.id.clone();
        if e.mode == EditMode::Bind {
            self.mutate(
                |r| PanelCommand::Bind {
                    target,
                    key: Some(name),
                    expected_contract: Some(choice.contract),
                    reply: Some(r),
                },
                lesportal_ui::zh!("form.bound"),
                w,
                cx,
            );
            return;
        }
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
                lesportal_ui::zh!("form.renamed"),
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
                lesportal_ui::zh!("form.saved"),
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
