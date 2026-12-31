use serde::{Deserialize, Serialize};

macro_rules! choices {
    ($name:ident { $first:ident => $first_label:literal $(, $item:ident => $label:literal)* $(,)? }) => {
        #[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
        #[serde(rename_all = "camelCase")]
        pub enum $name {
            #[default]
            $first,
            $($item),*
        }
        impl $name {
            pub fn label(self) -> &'static str {
                match self {
                    Self::$first => $first_label,
                    $(Self::$item => $label),*
                }
            }
        }
    }
}

choices!(Source { Inline => "内联脚本", File => "脚本文件", Program => "可执行程序", Shortcut => "发送快捷键" });
choices!(Interpreter {
    WindowsPowerShell => "Windows PowerShell 5.1",
    Cmd => "CMD",
    PowerShell7 => "PowerShell 7",
    Python => "Python",
    Node => "Node.js",
    GitBash => "Git Bash",
    Wsl => "WSL",
    Custom => "自定义解释器",
});
choices!(RunMode { Silent => "静默运行", Terminal => "独立终端", Launch => "启动应用" });
choices!(Passing { File => "脚本文件路径", Text => "脚本正文参数" });

impl Source {
    pub fn icon(self) -> &'static str {
        match self {
            Self::Inline => "square-terminal",
            Self::File => "file-terminal",
            Self::Program => "app-window",
            Self::Shortcut => "keyboard",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub name: String,
    pub executable: String,
    pub arguments: Vec<String>,
    pub extension: String,
    pub passing: Passing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IssueField {
    Name,
    Content,
    Environment,
    ProfileName,
    Executable,
    Extension,
    ProfileArguments,
    Directory,
    Arguments,
    Distribution,
}

pub(crate) type Issues = Vec<(IssueField, String)>;

fn first_issue(issues: Issues) -> Result<(), String> {
    issues
        .into_iter()
        .next()
        .map_or(Ok(()), |(_, message)| Err(message))
}

impl Profile {
    pub fn validate(&self) -> Result<(), String> {
        let mut issues = Issues::new();
        self.collect_issues(&mut issues);
        first_issue(issues)
    }

    fn collect_issues(&self, issues: &mut Issues) {
        if self.name.trim().is_empty() {
            issues.push((IssueField::ProfileName, "请填写环境名称。".into()));
        }
        if self.executable.trim().is_empty() {
            issues.push((IssueField::Executable, "请选择解释器程序。".into()));
        }
        let extension = self.extension.trim_start_matches('.');
        if self.passing == Passing::File
            && (extension.is_empty()
                || extension.len() > 20
                || !extension.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            issues.push((
                IssueField::Extension,
                "请填写由英文字母或数字组成的脚本扩展名，例如 py。".into(),
            ));
        }
        check_nul(issues, IssueField::Executable, [&self.executable]);
        check_nul(issues, IssueField::ProfileArguments, &self.arguments);
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Script {
    pub name: String,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chord: Option<lesportal_protocol::AppChord>,
    pub body: String,
    pub path: String,
    pub interpreter: Interpreter,
    #[serde(default)]
    pub interpreter_path: Option<String>,
    pub arguments: Vec<String>,
    pub working_directory: String,
    pub mode: RunMode,
    pub elevated: bool,
    pub profile: Option<Profile>,
    pub distribution: String,
}

impl Script {
    pub fn validate(&self) -> Result<(), String> {
        first_issue(self.issues(false))
    }

    pub fn validate_portable(&self) -> Result<(), String> {
        first_issue(self.issues(true))
    }

    pub(crate) fn issues(&self, allow_missing_profile: bool) -> Issues {
        let mut issues = Issues::new();
        if self.interpreter_path.as_deref().is_some_and(|p| {
            !p.is_empty()
                && (p.contains('\0')
                    || !std::path::Path::new(p).is_absolute()
                    || !std::path::Path::new(p)
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("exe")))
        }) {
            issues.push((
                IssueField::Environment,
                "解释器位置必须是 .exe 程序的绝对路径。".into(),
            ));
        }
        if self.name.trim().is_empty() {
            issues.push((IssueField::Name, "请填写动作名称。".into()));
        } else if self.name.trim().chars().count() > 128 || self.name.chars().any(char::is_control)
        {
            issues.push((
                IssueField::Name,
                "脚本名称须为 1 至 128 个字符，且不能包含换行。".into(),
            ));
        }
        match self.source {
            Source::Shortcut => {
                if self.chord.is_none() {
                    issues.push((IssueField::Content, "请选择要发送的按键。".into()));
                }
                if !self.body.is_empty()
                    || !self.path.is_empty()
                    || !self.arguments.is_empty()
                    || !self.working_directory.is_empty()
                    || !self.distribution.is_empty()
                    || self.elevated
                    || self.profile.is_some()
                    || self.interpreter_path.is_some()
                    || self.mode != RunMode::Silent
                    || self.interpreter != Interpreter::default()
                {
                    issues.push((
                        IssueField::Content,
                        "发送快捷键动作只能保存按键和名称。".into(),
                    ));
                }
                return issues;
            }
            _ if self.chord.is_some() => {
                issues.push((IssueField::Content, "仅发送快捷键动作可以携带按键。".into()))
            }
            Source::Inline if self.body.trim().is_empty() => {
                issues.push((IssueField::Content, "请输入脚本内容。".into()))
            }
            Source::File | Source::Program if self.path.trim().is_empty() => {
                let message = if self.source == Source::File {
                    "请选择脚本文件。"
                } else {
                    "请选择可执行程序。"
                };
                issues.push((IssueField::Content, message.into()));
            }
            _ => {}
        }
        if self.source != Source::Program && self.interpreter == Interpreter::Custom {
            if let Some(profile) = &self.profile {
                profile.collect_issues(&mut issues);
            } else if !allow_missing_profile {
                issues.push((IssueField::Environment, "请选择自定义解释器。".into()));
            }
        }
        if self.source != Source::Program
            && self.interpreter == Interpreter::Cmd
            && self.arguments.iter().any(|s| s.contains(['"', '\r', '\n']))
        {
            issues.push((
                IssueField::Arguments,
                "CMD 批处理参数不支持内嵌双引号或换行。请调整参数或使用其他解释器。".into(),
            ));
        }
        check_nul(&mut issues, IssueField::Content, [&self.body, &self.path]);
        check_nul(
            &mut issues,
            IssueField::Directory,
            [&self.working_directory],
        );
        check_nul(&mut issues, IssueField::Distribution, [&self.distribution]);
        check_nul(&mut issues, IssueField::Arguments, &self.arguments);
        issues
    }
}

fn check_nul<'a>(
    issues: &mut Issues,
    field: IssueField,
    values: impl IntoIterator<Item = &'a String>,
) {
    if values.into_iter().any(|s| s.contains('\0')) {
        issues.push((field, "命令、路径或参数中含有系统无法传递的空字符。".into()));
    }
}
