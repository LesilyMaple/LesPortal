use crate::{
    model::{Interpreter, Script},
    ui::Entry,
};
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
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportDecision {
    pub disposition: ImportDisposition,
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
    pub fn default_decision(&self) -> ImportDecision {
        ImportDecision {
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
