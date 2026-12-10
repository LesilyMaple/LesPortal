use super::{Entry, editor::Editor};
use crate::{
    interpreters::{resolve_locations, selected_interpreter},
    local_path::{local_program, needs_explicit_probe, probe_allowed},
    model::{Script, Source},
};
use gpui_kit::Context;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct SourceHealth {
    pub(super) issues: HashMap<String, Vec<String>>,
    checking: bool,
    refresh_again: bool,
}

impl Editor {
    pub(super) fn refresh_locations(&mut self, cx: &mut Context<Self>) {
        let Some(embedded) = &mut self.embedded else {
            return;
        };
        if embedded.disconnected {
            return;
        }
        if embedded.health.checking {
            embedded.health.refresh_again = true;
            return;
        }
        embedded.health.checking = true;
        // Do not copy script bodies or arguments into the metadata worker.
        let rows: Vec<_> = self
            .entries
            .iter()
            // Pending imports already carry the exact repair instructions and can contain unapproved paths.
            .filter(|e| e.pending.is_empty() && e.script.source != Source::Shortcut)
            .map(|Entry { id, script, .. }| {
                (
                    id.clone(),
                    Script {
                        source: script.source,
                        path: script.path.clone(),
                        working_directory: script.working_directory.clone(),
                        interpreter: script.interpreter,
                        interpreter_path: script.interpreter_path.clone(),
                        ..Default::default()
                    },
                )
            })
            .collect();
        if rows.is_empty() {
            embedded.health.checking = false;
            embedded.health.issues.clear();
            return;
        }
        let task = cx.background_executor().spawn(async move {
            let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
            let remote_search_path =
                std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                    .any(|dir| dir.is_absolute() && needs_explicit_probe(&dir));
            let mut result = HashMap::new();
            for (id, script) in rows {
                let mut issues = Vec::new();
                if script.source != Source::Program
                    && script
                        .interpreter_path
                        .as_deref()
                        .is_none_or(|p| p.is_empty() || probe_allowed(Path::new(p), &[]))
                    && let Err(why) = selected_interpreter(&script)
                {
                    issues.push(why);
                }
                if let Some(home) = &home {
                    let (cwd, target, linux_path) = resolve_locations(&script, home);
                    if script.source != Source::Inline
                        && !linux_path
                        && probe_allowed(&target, &[])
                        && !target.is_file()
                        && !(script.source == Source::Program
                            && (local_program(script.path.trim()).is_some()
                                || (remote_search_path
                                    && Path::new(script.path.trim()).components().count() == 1)))
                    {
                        issues.push(format!(
                            "找不到{}「{}」，请重新定位。",
                            script.source.label(),
                            target.display()
                        ));
                    }
                    if !script.working_directory.trim().is_empty()
                        && probe_allowed(&cwd, &[])
                        && !cwd.is_dir()
                    {
                        issues.push(format!("找不到工作目录「{}」，请重新定位。", cwd.display()));
                    }
                }
                if !issues.is_empty() {
                    result.insert(id, issues);
                }
            }
            result
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                let Some(embedded) = &mut view.embedded else {
                    return;
                };
                embedded.health.checking = false;
                if std::mem::take(&mut embedded.health.refresh_again) {
                    view.refresh_locations(cx);
                } else {
                    embedded.health.issues = result;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
