use super::{editor::Editor, shortcut::ChordInput};
use crate::model::{Interpreter, Passing, Profile, RunMode, Script, Source};
use gpui_kit::{
    component::input::{InputEvent, InputState, TextareaState},
    prelude::*,
    *,
};

pub(super) type Line = Entity<InputState>;

pub(super) fn line(
    value: &str,
    placeholder: &'static str,
    w: &mut Window,
    cx: &mut Context<Editor>,
) -> Line {
    cx.new(|cx| {
        InputState::new(w, cx)
            .placeholder(placeholder)
            .default_value(value.to_owned())
    })
}

// Register at creation so arguments added later and custom profiles also refresh
// the editor footer. Search and transfer inputs use their own change handlers.
pub(super) fn draft_line(
    value: &str,
    placeholder: &'static str,
    w: &mut Window,
    cx: &mut Context<Editor>,
) -> Line {
    let field = line(value, placeholder, w, cx);
    cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            cx.notify();
        }
    })
    .detach();
    field
}

pub(super) struct Fields {
    /// Recomputed once per render for the current draft. Submission validates
    /// the live values independently, including save requests from the Host.
    pub issues: crate::model::Issues,
    pub name: Line,
    pub path: Line,
    pub body: Entity<TextareaState>,
    pub cwd: Line,
    pub arguments: Vec<Line>,
    pub distribution: Line,
    pub profile_name: Line,
    pub executable: Line,
    pub extension: Line,
    pub profile_args: Vec<Line>,
    pub passing: Passing,
    pub source: Source,
    pub chord: ChordInput,
    pub interpreter: Interpreter,
    pub interpreter_path: Option<String>,
    pub environment_chosen: bool,
    pinned_profile_program: String,
    pub mode: RunMode,
    pub elevated: bool,
}

impl Fields {
    pub fn new(script: &Script, embedded: bool, w: &mut Window, cx: &mut Context<Editor>) -> Self {
        let profile = script.profile.clone().unwrap_or_default();
        Self {
            issues: Vec::new(),
            name: draft_line(
                &script.name,
                if embedded {
                    "动作名称"
                } else {
                    "例如：打开工作目录"
                },
                w,
                cx,
            ),
            path: draft_line(&script.path, "选择文件，或输入路径", w, cx),
            body: cx.new(|cx| {
                let (min, max) = if embedded { (7, 18) } else { (4, 12) };
                TextareaState::new(w, cx)
                    .auto_grow(min, max)
                    .soft_wrap(true)
                    .placeholder("在这里编写脚本")
                    .default_value(script.body.clone())
            }),
            cwd: draft_line(&script.working_directory, "使用默认工作目录", w, cx),
            arguments: script
                .arguments
                .iter()
                .map(|s| draft_line(s, "参数值", w, cx))
                .collect(),
            distribution: draft_line(&script.distribution, "使用 WSL 默认发行版", w, cx),
            profile_name: draft_line(&profile.name, "例如：项目 Python", w, cx),
            executable: draft_line(&profile.executable, "解释器的完整路径或程序名", w, cx),
            extension: draft_line(&profile.extension, "例如：py", w, cx),
            profile_args: profile
                .arguments
                .iter()
                .map(|s| draft_line(s, "启动参数", w, cx))
                .collect(),
            passing: profile.passing,
            source: script.source,
            chord: ChordInput::from(script.chord),
            interpreter: script.interpreter,
            interpreter_path: script.interpreter_path.clone(),
            environment_chosen: script.interpreter_path.is_some(),
            pinned_profile_program: profile.executable,
            mode: script.mode,
            elevated: script.elevated,
        }
    }

    pub fn set_profile(&mut self, profile: &Profile, w: &mut Window, cx: &mut Context<Editor>) {
        self.profile_name
            .update(cx, |v, cx| v.set_value(profile.name.clone(), w, cx));
        self.executable
            .update(cx, |v, cx| v.set_value(profile.executable.clone(), w, cx));
        self.extension
            .update(cx, |v, cx| v.set_value(profile.extension.clone(), w, cx));
        self.profile_args = profile
            .arguments
            .iter()
            .map(|s| draft_line(s, "启动参数", w, cx))
            .collect();
        self.passing = profile.passing;
        self.interpreter = Interpreter::Custom;
        self.interpreter_path = None;
        self.pinned_profile_program = profile.executable.clone();
    }

    pub fn bind(&mut self, path: String, w: &mut Window, cx: &mut Context<Editor>) {
        if self.interpreter == Interpreter::Custom {
            self.executable
                .update(cx, |v, cx| v.set_value(path.clone(), w, cx));
            self.pinned_profile_program = path.clone();
        }
        self.interpreter_path = Some(path);
        self.environment_chosen = true;
    }

    pub fn binding(&self, cx: &App) -> Option<String> {
        if self.source == Source::Program
            || (self.interpreter == Interpreter::Custom
                && self.executable.read(cx).value().trim() != self.pinned_profile_program.trim())
        {
            None
        } else {
            self.interpreter_path.clone()
        }
    }

    pub fn profile(&self, cx: &App) -> Profile {
        Profile {
            name: self.profile_name.read(cx).value().trim().to_owned(),
            executable: self.executable.read(cx).value().trim().to_owned(),
            extension: self.extension.read(cx).value().trim().to_owned(),
            passing: self.passing,
            arguments: values(&self.profile_args, cx),
        }
    }

    pub fn script(&self, cx: &App) -> Script {
        if self.source == Source::Shortcut {
            return Script {
                name: self.name.read(cx).value().to_string(),
                source: self.source,
                chord: self.chord.value().ok().flatten(),
                ..Default::default()
            };
        }
        Script {
            chord: None,
            name: self.name.read(cx).value().to_string(),
            source: self.source,
            body: if self.source == Source::Inline {
                self.body.read(cx).value().to_string()
            } else {
                String::new()
            },
            path: if self.source == Source::Inline {
                String::new()
            } else {
                self.path.read(cx).value().to_string()
            },
            interpreter: self.interpreter,
            interpreter_path: self.binding(cx),
            arguments: values(&self.arguments, cx),
            working_directory: self.cwd.read(cx).value().to_string(),
            mode: self.mode,
            elevated: self.elevated,
            profile: (self.interpreter == Interpreter::Custom && self.source != Source::Program)
                .then(|| self.profile(cx)),
            distribution: if self.interpreter == Interpreter::Wsl && self.source != Source::Program
            {
                self.distribution.read(cx).value().to_string()
            } else {
                String::new()
            },
        }
    }
}

fn values(inputs: &[Line], cx: &App) -> Vec<String> {
    inputs
        .iter()
        .map(|input| input.read(cx).value().to_string())
        .collect()
}
