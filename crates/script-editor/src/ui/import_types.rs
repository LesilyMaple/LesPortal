use crate::{
    model::{Interpreter, Script, Source},
    ui::Entry,
};
use lesportal_ui::{IconChoice, ScriptIcon, ScriptIconChange};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportKind {
    New,
    Identical,
    Conflict,
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportDisposition {
    Add,
    Skip,
    Update,
    Copy,
    IconOnly,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportDecision {
    pub disposition: ImportDisposition,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub use_package_icon: bool,
    pub target_path: Option<String>,
    pub working_directory: Option<String>,
    pub interpreter: Option<Interpreter>,
    pub interpreter_path: Option<String>,
    pub distribution: Option<String>,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AttachmentInfo {
    pub name: String,
    pub size: usize,
    pub preview: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportRow {
    #[serde(default)]
    pub local_icon: ScriptIcon,
    #[serde(default)]
    pub package_icon: Option<ScriptIcon>,
    pub incoming: Script,
    pub proposed: Script,
    pub existing: Option<Entry>,
    pub kind: ImportKind,
    pub issues: Vec<String>,
    pub attachment: Option<AttachmentInfo>,
    pub attachment_changed: bool,
    pub can_adopt_attachment: bool,
    pub needs_shell_choice: bool,
    pub target_unset: bool,
}

impl ImportRow {
    pub fn icon_change(
        &self,
        choice: &ImportDecision,
        target: &Script,
    ) -> Option<ScriptIconChange> {
        let before = match choice.disposition {
            ImportDisposition::Skip => return None,
            ImportDisposition::Add | ImportDisposition::Copy => ScriptIcon::default(),
            ImportDisposition::Update | ImportDisposition::IconOnly => self.local_icon.clone(),
        };
        // Resolve this after local path repairs. A manual override may hide an
        // EXE thumbnail, which must not resurface after the program is replaced.
        let mut after = before.clone();
        let same_program = target.source == Source::Program
            && self.existing.as_ref().is_some_and(|entry| {
                entry.script.source == Source::Program
                    && entry.script.path == target.path
                    && (std::path::Path::new(&target.path).is_absolute()
                        || entry.script.working_directory == target.working_directory)
            });
        if !same_program {
            after.automatic = None;
        }
        if (choice.disposition != ImportDisposition::Update || choice.use_package_icon)
            && let Some(package) = &self.package_icon
        {
            after.choice = package.choice.clone();
            after.fallback = package.fallback.clone();
            after.style = package.style;
            if let Some(bytes) = &package.automatic {
                if target.source == Source::Program {
                    after.automatic = Some(bytes.clone());
                } else if choice.disposition == ImportDisposition::IconOnly {
                    // The user explicitly selected the package image for a different type.
                    after.choice = IconChoice::Png(bytes.clone());
                }
            }
        }
        (before != after).then_some(ScriptIconChange { before, after })
    }

    pub fn different_icon(&self) -> bool {
        self.package_icon.is_some()
            && self.existing.as_ref().is_some_and(|entry| {
                let decision = ImportDecision {
                    disposition: ImportDisposition::IconOnly,
                    ..self.default_decision()
                };
                self.icon_change(&decision, &entry.script).is_some()
            })
    }

    pub fn default_decision(&self) -> ImportDecision {
        ImportDecision {
            use_package_icon: self.package_icon.is_some()
                && self.local_icon.choice == IconChoice::Default
                && self.local_icon.style.is_default(),
            disposition: if self.kind == ImportKind::New {
                ImportDisposition::Add
            } else {
                ImportDisposition::Skip
            },
            target_path: None,
            working_directory: None,
            interpreter: None,
            interpreter_path: None,
            distribution: None,
        }
    }
}
