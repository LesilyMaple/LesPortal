use super::*;
use lesportal_protocol::{ActionDefinition, ActionEntrypoint};
use std::ops::ControlFlow;

/// Binding and panel selection always pin the stable triple, independent of the display order.
#[derive(Clone)]
pub(crate) struct PanelEntry {
    pub target: TargetId,
    pub title: String,
    pub plugin_name: String,
    pub action_title: String,
    pub contract: String,
    pub palette_text_field: Option<String>,
    ranking: PanelRanking,
    selection: ContextInput,
    app: ContextInput,
    paste: bool,
    chord: bool,
    handoff: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct PanelRanking {
    pub favorite: bool,
    pub uses: u64,
    pub last_used: i64,
}

// A freshly enumerated entry exposes its snapshot's ranking to existing callers.
// Long-lived views look up ranking in their current LibraryState by target.
impl std::ops::Deref for PanelEntry {
    type Target = PanelRanking;

    fn deref(&self) -> &Self::Target {
        &self.ranking
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ContextInput {
    Unused,
    Optional,
    Required,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ContextFields {
    pub app: bool,
    pub selection: bool,
    pub paste: bool,
    pub chord: bool,
    pub handoff: bool,
}

fn accepts_context(input: &Value, field: &str, explicit: bool) -> bool {
    !explicit || input.get(field).is_none()
}

impl ContextFields {
    pub(super) fn for_action(
        pkg: &InstalledPackage,
        a: &ActionDefinition,
        input: &Value,
        explicit: bool,
    ) -> Self {
        let needs = |source: &str, permission: &str| {
            a.context_inputs
                .get(source)
                .is_some_and(|field| accepts_context(input, field, explicit))
                && pkg
                    .manifest
                    .requested_permissions
                    .iter()
                    .any(|p| p == permission)
        };
        Self {
            app: needs("app", "context.app"),
            selection: needs("selection", "context.selection"),
            paste: pkg.manifest.permits_clipboard_paste(a),
            chord: pkg.manifest.foreground_chord(&a.action_id).is_some()
                || (explicit
                    && a.action_id == lesportal_protocol::SCRIPT_RUN
                    && input.get("chord").is_some()
                    && pkg.manifest.supports_script_chords()),
            handoff: pkg.manifest.foreground_window(&a.action_id).is_some(),
        }
    }
}

impl PanelEntry {
    pub(crate) fn context_fields(&self) -> ContextFields {
        ContextFields {
            app: self.app != ContextInput::Unused,
            selection: self.selection != ContextInput::Unused,
            paste: self.paste,
            chord: self.chord,
            handoff: self.handoff,
        }
    }

    /// None means required context is missing. Otherwise, the flag indicates
    /// whether invoking this entry would use a captured value.
    pub(crate) fn context_match(&self, context: &PanelContext) -> Option<bool> {
        let app = context.app.is_some();
        let selection = context
            .selection
            .as_deref()
            .is_some_and(|text| !text.is_empty());
        if (self.app == ContextInput::Required && !app)
            || (self.selection == ContextInput::Required && !selection)
        {
            return None;
        }
        Some(
            (self.app != ContextInput::Unused && app)
                || (self.selection != ContextInput::Unused && selection),
        )
    }
}

#[derive(Clone, Default, Debug)]
pub(crate) struct PanelContext {
    pub palette_text: Option<String>,
    pub windows: crate::desktop::WindowTargets,
    pub app: Option<String>,
    pub selection: Option<String>,
    pub unavailable: Option<String>,
}

impl PanelContext {
    fn action_input(
        &mut self,
        manifest: &lesportal_protocol::Manifest,
        action: &ActionDefinition,
        mut input: Value,
        explicit: bool,
        palette_candidate: bool,
    ) -> Result<Value, String> {
        let palette_field = if let Some(text) = self.palette_text.take() {
            let field = manifest
                .palette_text_field(&action.action_id)
                .filter(|_| palette_candidate && !text.trim().is_empty())
                .ok_or(lesportal_ui::zh!("palette.stale"))?;
            input
                .as_object_mut()
                .ok_or(lesportal_ui::zh!("invoke.objectRequired"))?
                .insert(field.to_owned(), Value::String(text));
            Some(field)
        } else {
            None
        };
        for (source, field) in &action.context_inputs {
            if !manifest
                .requested_permissions
                .iter()
                .any(|p| p == &format!("context.{source}"))
            {
                return Err(lesportal_ui::zh!("invoke.permission").into());
            }
            if palette_field == Some(field.as_str()) || !accepts_context(&input, field, explicit) {
                continue;
            }
            let text = match source.as_str() {
                "app" => self.app.as_deref(),
                "selection" => self.selection.as_deref().filter(|s| !s.is_empty()),
                _ => return Err(lesportal_ui::zh!("invoke.unsupported").into()),
            };
            if let Some(text) = text {
                input
                    .as_object_mut()
                    .ok_or(lesportal_ui::zh!("invoke.objectRequired"))?
                    .insert(field.clone(), Value::String(text.into()));
            } else if action
                .input
                .properties()
                .get(field)
                .is_some_and(|f| f.required)
                && input.get(field).is_none()
            {
                let mut reason =
                    format!(lesportal_ui::zh!("invoke.missingContext"), source = source);
                if source == "selection"
                    && let Some(detail) = &self.unavailable
                {
                    reason.push_str(" · ");
                    reason.push_str(detail);
                }
                return Err(reason);
            }
        }
        Ok(input)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum PanelReceipt {
    Submitted(String),
    Confirmation(String),
    ScriptSettings,
}

impl PanelReceipt {
    pub(super) fn notice(&self) -> Option<String> {
        match self {
            Self::Submitted(_) | Self::ScriptSettings => None,
            Self::Confirmation(_) => Some(lesportal_ui::zh!("invoke.confirmRisk").into()),
        }
    }
}

type WriteReply = Option<async_channel::Sender<Result<(), String>>>;
type SubmitReply = async_channel::Sender<Result<PanelReceipt, String>>;

pub(crate) enum PanelCommand {
    Save {
        target: TargetId,
        contract: String,
        name: String,
        input: Value,
        reply: WriteReply,
    },
    Rename {
        target: TargetId,
        name: String,
        reply: WriteReply,
    },
    Favorite {
        target: TargetId,
        enabled: bool,
        reply: WriteReply,
    },
    Bind {
        target: TargetId,
        key: Option<String>,
        expected_contract: Option<String>,
        reply: WriteReply,
    },
    SetEntrypoint {
        target: TargetId,
        entry: ActionEntrypoint,
        enabled: bool,
        expected_contract: String,
        reply: WriteReply,
    },
    ShortcutCaptureFailed {
        plugin: String,
    },
    Submit {
        target: TargetId,
        contract: String,
        input: Option<Value>,
        context: PanelContext,
        reply: SubmitReply,
    },
    Confirm {
        token: String,
        reply: SubmitReply,
    },
}

impl LibraryState {
    pub(super) fn require_entrypoint(
        &self,
        target: &TargetId,
        entry: ActionEntrypoint,
    ) -> Result<(), String> {
        if self.entrypoint_enabled(target, entry) {
            Ok(())
        } else {
            Err(lesportal_ui::zh!("invoke.entrypointDisabled").into())
        }
    }

    pub(crate) fn panel_input(&self, target: &TargetId) -> Result<&Value, String> {
        self.resolve_target(target).map(|(_, _, input)| input)
    }

    pub(crate) fn panel_index_changed(&self, prev: &Self) -> bool {
        self.activity.closing != prev.activity.closing
            || !Arc::ptr_eq(&self.entrypoint_preferences, &prev.entrypoint_preferences)
            || self.ai_ready() != prev.ai_ready()
            || self.packages.len() != prev.packages.len()
            || self.packages.iter().zip(&prev.packages).any(|(p, old)| {
                let id = &p.manifest.plugin_id;
                id != &old.manifest.plugin_id
                    || p.content_hash != old.content_hash
                    || p.source != old.source
                    || !Arc::ptr_eq(&p.named_configs, &old.named_configs)
                    || self.package_discoverable(p) != prev.package_discoverable(old)
                    || self.pending_uninstalls.contains_key(id)
                        != prev.pending_uninstalls.contains_key(id)
            })
    }

    pub(crate) fn panel_ranking_changed(&self, prev: &Self) -> bool {
        self.activity.desktop.home_order != prev.activity.desktop.home_order
            || !Arc::ptr_eq(&self.favorites, &prev.favorites)
            || !Arc::ptr_eq(&self.usage, &prev.usage)
    }

    pub(crate) fn panel_ranking(&self, target: &TargetId) -> PanelRanking {
        let (uses, last_used) = self.usage.get(target).copied().unwrap_or_default();
        PanelRanking {
            favorite: self.favorites.contains(target),
            uses,
            last_used,
        }
    }

    pub(crate) fn panel_context_fields(&self) -> ContextFields {
        let mut fields = ContextFields::default();
        self.visit_entries(
            ActionEntrypoint::Palette,
            |target, pkg, action, _, input| {
                if self.activity.risk_policy(pkg, action) != "deny" {
                    let needed =
                        ContextFields::for_action(pkg, action, input, target.config.is_some());
                    fields.app |= needed.app;
                    fields.selection |= needed.selection;
                    fields.paste |= needed.paste;
                    fields.chord |= needed.chord;
                }
                if fields.app && fields.selection && fields.paste && fields.chord {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        fields
    }

    pub(crate) fn panel_entries(&self) -> Vec<PanelEntry> {
        self.entries_for(ActionEntrypoint::Palette)
    }

    pub(crate) fn has_entry_for(&self, entry: ActionEntrypoint) -> bool {
        let mut found = false;
        self.visit_entries(entry, |_, _, _, _, _| {
            found = true;
            ControlFlow::Break(())
        });
        found
    }

    pub(crate) fn entries_for(&self, entry: ActionEntrypoint) -> Vec<PanelEntry> {
        let mut entries = Vec::new();
        self.visit_entries(entry, |target, pkg, action, title, input| {
            entries.push(self.panel_entry(pkg, action, target, title, input));
            ControlFlow::Continue(())
        });
        entries
    }

    fn visit_entries(
        &self,
        entry: ActionEntrypoint,
        mut visit: impl FnMut(
            TargetId,
            &InstalledPackage,
            &ActionDefinition,
            &str,
            &Value,
        ) -> ControlFlow<()>,
    ) {
        if self.activity.closing {
            return;
        }
        let published = self.published_actions();
        for pkg in &self.packages {
            let plugin = &pkg.manifest.plugin_id;
            if plugin == lesportal_protocol::AI_PROVIDER
                || !self.package_discoverable(pkg)
                || self.pending_uninstalls.contains_key(plugin)
            {
                continue;
            }
            let mut available = BTreeMap::new();
            for a in &pkg.manifest.actions {
                if published.contains(&(plugin.clone(), a.action_id.clone())) {
                    available.insert(a.action_id.as_str(), a);
                    // The management action is the empty-library entry; expose only named runs.
                    if plugin == lesportal_protocol::SCRIPT_PLUGIN
                        && a.action_id == lesportal_protocol::SCRIPT_RUN
                    {
                        continue;
                    }
                    let target = TargetId::action(plugin, &a.action_id);
                    if self.action_entrypoint_enabled(&target, a, entry)
                        && visit(target, pkg, a, pkg.manifest.action_title(a), &a.defaults)
                            .is_break()
                    {
                        return;
                    }
                }
            }
            for config in pkg.named_configs.iter() {
                if let Some(a) = available.get(config.action.as_str())
                    && let Ok(input) = &config.parameters
                {
                    let target = TargetId {
                        plugin: plugin.clone(),
                        action: a.action_id.clone(),
                        config: Some(config.id.clone()),
                    };
                    if self.action_entrypoint_enabled(&target, a, entry)
                        && visit(target, pkg, a, &config.name, input).is_break()
                    {
                        return;
                    }
                }
            }
        }
    }

    pub(super) fn panel_entry(
        &self,
        pkg: &InstalledPackage,
        a: &ActionDefinition,
        target: TargetId,
        title: &str,
        input: &Value,
    ) -> PanelEntry {
        let fields = ContextFields::for_action(pkg, a, input, target.config.is_some());
        let context_input = |source: &str, needed: bool| {
            let Some(field) = a.context_inputs.get(source) else {
                return ContextInput::Unused;
            };
            let has_value = input.get(field).is_some();
            if !needed {
                ContextInput::Unused
            } else if !has_value && a.input.properties().get(field).is_some_and(|f| f.required) {
                ContextInput::Required
            } else {
                ContextInput::Optional
            }
        };
        let selection = context_input("selection", fields.selection);
        let app = context_input("app", fields.app);
        let palette_text_field = pkg
            .manifest
            .palette_text_field(&a.action_id)
            .filter(|_| target.config.is_none())
            .map(str::to_owned);
        let handoff =
            TargetId::is_script_settings(&target.plugin, &target.action, target.config.is_some())
                || (fields.handoff && self.activity.risk_policy(pkg, a) == "allow");
        let contract = invocation_contract(pkg, a, target.config.is_some(), input);
        PanelEntry {
            ranking: self.panel_ranking(&target),
            target,
            title: title.into(),
            plugin_name: pkg.manifest.name.clone(),
            action_title: pkg.manifest.action_title(a).into(),
            contract,
            palette_text_field,
            selection,
            app,
            paste: fields.paste,
            chord: fields.chord,
            handoff,
        }
    }

    pub(super) fn resolve_target(
        &self,
        target: &TargetId,
    ) -> Result<(&InstalledPackage, &ActionDefinition, &Value), String> {
        if target.plugin == lesportal_protocol::AI_PROVIDER {
            return Err(lesportal_ui::zh!("host.ai.internalAction").into());
        }
        if self.activity.closing {
            return Err(lesportal_ui::zh!("invoke.quitting").into());
        }
        let pkg = self
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == target.plugin)
            .ok_or(lesportal_ui::zh!("invoke.uninstalled"))?;
        if !pkg.enabled
            || !self.runtime_discoverable(&target.plugin)
            || self.pending_uninstalls.contains_key(&target.plugin)
        {
            return Err(lesportal_ui::zh!("invoke.disabled").into());
        }
        if let Some(reason) = self.action_dependency_issue(&target.plugin, &target.action) {
            return Err(reason);
        }
        let a = pkg
            .manifest
            .actions
            .iter()
            .find(|a| a.action_id == target.action)
            .ok_or(lesportal_ui::zh!("invoke.actionRemoved"))?;
        let input = if let Some(id) = &target.config {
            let config = pkg
                .named_configs
                .iter()
                .find(|c| c.id == *id && c.action == target.action)
                .ok_or(lesportal_ui::zh!("invoke.configRemoved"))?;
            config.parameters.as_ref().map_err(Clone::clone)?
        } else {
            &a.defaults
        };
        Ok((pkg, a, input))
    }
}

// 同身份重新安装不同内容后，已打开的会话须重新选择当前动作契约。
pub(super) fn selection_contract(pkg: &InstalledPackage, a: &ActionDefinition) -> String {
    crate::catalog::action_contract(a, &pkg.content_hash, &pkg.source)
}

// Persist bindings using their normal action contract. A pending gesture or
// panel selection additionally pins the revision the user actually selected.
pub(super) fn invocation_contract(
    pkg: &InstalledPackage,
    action: &ActionDefinition,
    named: bool,
    input: &Value,
) -> String {
    let contract = selection_contract(pkg, action);
    if named
        && pkg.manifest.plugin_id == lesportal_protocol::SCRIPT_PLUGIN
        && action.action_id == lesportal_protocol::SCRIPT_RUN
        && let Some(revision) = input["revision"].as_u64()
    {
        return format!("{contract}#script-{revision}");
    }
    contract
}

impl Library {
    pub(super) fn prepare_target(
        &mut self,
        c: &Catalog,
        target: TargetId,
        contract: Option<&str>,
        edited: Option<Value>,
        mut context: PanelContext,
        entry: ActionEntrypoint,
    ) -> Result<PanelReceipt, String> {
        let (pkg, action, saved) = self.state.resolve_target(&target)?;
        self.state
            .require_entrypoint(&target, entry)
            .inspect_err(|_| {
                self.diagnostics
                    .host(&target.plugin, "ACTION_ENTRYPOINT_DISABLED");
            })?;
        if contract
            .is_some_and(|v| v != invocation_contract(pkg, action, target.config.is_some(), saved))
        {
            if target.is_script() {
                self.diagnostics
                    .host(&target.plugin, "SCRIPT_VERSION_CHANGED");
                return Err("SCRIPT_VERSION_CHANGED · 脚本入口已更新，请重新选择。".into());
            }
            return Err(lesportal_ui::zh!("invoke.replaced").into());
        }
        // Report a denied invocation even when it requires context that we did not collect.
        if !TargetId::is_script_settings(&target.plugin, &target.action, target.config.is_some())
            && self.state.activity.risk_policy(pkg, action) == "deny"
        {
            self.diagnostics.host(&target.plugin, "RISK_DENIED");
            return Err(super::activity::RISK_DENIED.into());
        }
        let explicit = edited.is_some() || target.config.is_some();
        let input = edited.unwrap_or_else(|| saved.clone());
        let input = context.action_input(
            &pkg.manifest,
            action,
            input,
            explicit,
            entry == ActionEntrypoint::Palette && target.config.is_none(),
        )?;
        self.request_target(c, target, input, Some(entry), context.windows)
    }

    pub(super) fn panel_command(
        &mut self,
        c: &Catalog,
        command: PanelCommand,
    ) -> Result<Option<String>, String> {
        let (reply, result) = match command {
            PanelCommand::Submit {
                target,
                contract,
                input,
                context,
                reply,
            } => {
                let r = self.prepare_target(
                    c,
                    target,
                    Some(&contract),
                    input,
                    context,
                    ActionEntrypoint::Palette,
                );
                if reply.try_send(r.clone()).is_err()
                    && matches!(&r, Ok(PanelReceipt::Confirmation(_)))
                {
                    self.state.activity.prompt = None;
                    return Err(lesportal_ui::zh!("invoke.dismissed").into());
                }
                return r.map(|r| r.notice());
            }
            PanelCommand::Confirm { token, reply } => {
                let r = self.confirm_request(c, &token);
                let _ = reply.try_send(r.clone());
                return r.map(|r| r.notice());
            }
            PanelCommand::Bind {
                target,
                key,
                expected_contract,
                reply,
            } => {
                let result =
                    self.bind_target(c, &target, key.as_deref(), expected_contract.as_deref());
                if result.is_err() {
                    self.diagnostics
                        .host(&target.plugin, "SHORTCUT_BIND_FAILED");
                }
                (reply, result)
            }
            PanelCommand::ShortcutCaptureFailed { plugin } => {
                self.diagnostics.host(&plugin, "SHORTCUT_CAPTURE_FAILED");
                return Ok(None);
            }
            PanelCommand::SetEntrypoint {
                target,
                entry,
                enabled,
                expected_contract,
                reply,
            } => {
                let result = self.set_entrypoint(c, &target, entry, enabled, &expected_contract);
                if result.is_err() {
                    self.diagnostics
                        .host(&target.plugin, "ACTION_ENTRYPOINT_SAVE_FAILED");
                }
                (reply, result)
            }
            PanelCommand::Favorite {
                target,
                enabled,
                reply,
            } => (
                reply,
                (|| {
                    self.state.resolve_target(&target)?;
                    c.favorite(&target, enabled).map_err(|e| e.to_string())?;
                    self.state.favorites = Arc::new(c.favorites().map_err(|e| e.to_string())?);
                    Ok(())
                })(),
            ),
            PanelCommand::Save {
                target,
                contract,
                name,
                input,
                reply,
            } => (
                reply,
                (|| {
                    self.state.resolve_target(&target)?;
                    c.store_config(
                        &target.plugin,
                        &target.action,
                        &contract,
                        &input,
                        Some(&name),
                    )
                    .map_err(|e| e.to_string())?;
                    self.state.packages = c.list()?;
                    Ok(())
                })(),
            ),
            PanelCommand::Rename {
                target,
                name,
                reply,
            } => (
                reply,
                (|| {
                    self.state.resolve_target(&target)?;
                    c.rename_config(&target, &name).map_err(|e| e.to_string())?;
                    self.state.packages = c.list()?;
                    Ok(())
                })(),
            ),
        };
        // The initiating control presents its own result. Surface an error here
        // only when no local receiver could take it.
        if let Some(reply) = reply
            && reply.try_send(result.clone()).is_ok()
        {
            return Ok(None);
        }
        result.map(|()| None)
    }

    fn bind_target(
        &mut self,
        c: &Catalog,
        target: &TargetId,
        key: Option<&str>,
        expected_contract: Option<&str>,
    ) -> Result<(), String> {
        if self.state.activity.closing {
            return Err(lesportal_ui::zh!("invoke.quitting").into());
        }
        if let Some(key) = key {
            if target.plugin == lesportal_protocol::AI_PROVIDER {
                return Err(lesportal_ui::zh!("host.ai.internalAction").into());
            }
            let (package, action, input) = self.state.resolve_target(target)?;
            self.state
                .require_entrypoint(target, ActionEntrypoint::Shortcut)?;
            if expected_contract.is_some_and(|expected| {
                expected != selection_contract(package, action)
                    && expected
                        != invocation_contract(package, action, target.config.is_some(), input)
            }) {
                return Err(lesportal_ui::zh!("invoke.replaced").into());
            }
            let chord = self.state.activity.desktop.validate_plugin_chord(key)?;
            if let Some(other) = self.state.activity.bindings.iter().find(|b| b.key == chord) {
                if other.plugin != target.plugin
                    || other.action != target.action
                    || other.config != target.config
                {
                    return Err(format!(
                        lesportal_ui::zh!("invoke.conflict"),
                        chord,
                        other.plugin,
                        other.action,
                        other
                            .config
                            .as_deref()
                            .unwrap_or(lesportal_ui::zh!("invoke.original"))
                    ));
                }
            } else {
                let (_, mods, key) = crate::desktop::parse_chord(&chord)?;
                crate::desktop::probe_system_chord(mods, key)?;
            }
            let use_saved = self
                .state
                .activity
                .bindings
                .iter()
                .find(|b| {
                    b.plugin == target.plugin
                        && b.action == target.action
                        && b.config == target.config
                })
                .is_some_and(|b| b.use_saved);
            c.bind_action(
                &target.plugin,
                &target.action,
                &action.contract_version,
                target.config.as_deref(),
                use_saved,
                Some(&chord),
            )
            .map_err(|e| e.to_string())?;
        } else {
            c.bind_action(
                &target.plugin,
                &target.action,
                "",
                target.config.as_deref(),
                false,
                None,
            )
            .map_err(|e| e.to_string())?;
        }
        self.state
            .activity
            .set_bindings(c.bindings().map_err(|e| e.to_string())?);
        Ok(())
    }
}

#[cfg(test)]
mod text_input_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn explicit_palette_candidate_preserves_paragraphs_and_normal_invocation_uses_selection() {
        let mut source: Value = serde_json::from_slice(include_bytes!(
            "../../../../examples/process-plugin/package/manifest.json"
        ))
        .unwrap();
        source["optionalFeatures"]
            .as_array_mut()
            .unwrap()
            .push(json!(lesportal_protocol::PALETTE_TEXT_INPUT));
        source["extensions"]["palette.textInput"] =
            json!({"print-selection":{"field":"selectedText","match":"nonEmptyText"}});
        let manifest: lesportal_protocol::Manifest = serde_json::from_value(source).unwrap();
        let action = manifest
            .actions
            .iter()
            .find(|a| a.action_id == "print-selection")
            .unwrap();
        let make_context = |query: Option<&str>| PanelContext {
            palette_text: query.map(str::to_owned),
            selection: Some("original selection".into()),
            app: Some("source.exe".into()),
            ..Default::default()
        };
        let original = "  first\r\n\r\n第二段\nlast  ";
        let input = make_context(Some(original))
            .action_input(&manifest, action, json!({}), false, true)
            .unwrap();
        assert_eq!(
            input,
            json!({"selectedText":original,"sourceApp":"source.exe"})
        );
        let normal = make_context(None)
            .action_input(&manifest, action, json!({}), false, true)
            .unwrap();
        assert_eq!(normal["selectedText"], "original selection");
        let edited = make_context(None)
            .action_input(
                &manifest,
                action,
                json!({"selectedText":"edited\ntext"}),
                true,
                true,
            )
            .unwrap();
        assert_eq!(edited["selectedText"], "edited\ntext");
        assert!(
            make_context(Some(original))
                .action_input(&manifest, action, json!({}), false, false)
                .is_err()
        );
    }
}
