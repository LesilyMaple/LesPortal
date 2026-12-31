use super::{Catalog, CatalogResult};
use crate::session::{ExecutionState, SessionSnapshot};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::PathBuf,
    sync::{
        Arc, Mutex, RwLock, Weak,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
};

#[derive(Default)]
pub(super) struct ActivityRevisions {
    tasks: std::sync::atomic::AtomicU64,
    events: std::sync::atomic::AtomicU64,
    retention_revision: std::sync::atomic::AtomicU64,
    retention: Mutex<BTreeMap<String, RetentionLimits>>,
    result_expiry: Mutex<ResultExpiry>,
    feedback_scopes: Mutex<BTreeMap<String, Arc<RwLock<FeedbackVersions>>>>,
}

// The manifest permits only task/window defaults. An action that declares a window
// can keep that channel when the user changes between "auto" and "window".
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FeedbackVersions {
    copy: u64,
    window: u64,
    declared_window: u64,
    notification: u64,
    retired: bool,
}

impl FeedbackVersions {
    pub(super) fn change_mode(&mut self, mode: &str) {
        if mode != "copy" {
            self.copy += 1;
        }
        if mode != "window" {
            self.window += 1;
        }
        if !matches!(mode, "window" | "auto") {
            self.declared_window += 1;
        }
    }

    pub(super) fn change_notification(&mut self, notify: bool) {
        if !notify {
            self.notification += 1;
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FeedbackPermit {
    scope: Weak<RwLock<FeedbackVersions>>,
    issued: FeedbackVersions,
}

pub(crate) struct FeedbackAccess {
    pub copy: bool,
    pub window: bool,
    pub declared_window: bool,
    pub notification: bool,
}

#[derive(PartialEq, Eq)]
pub(crate) enum PermitError {
    Updating,
    Revoked,
}

impl FeedbackPermit {
    pub(crate) fn present<R>(
        &self,
        present: impl FnOnce(FeedbackAccess) -> R,
    ) -> Result<R, PermitError> {
        let scope = self.scope.upgrade().ok_or(PermitError::Revoked)?;
        let current = scope.try_read().map_err(|e| match e {
            std::sync::TryLockError::WouldBlock => PermitError::Updating,
            std::sync::TryLockError::Poisoned(_) => PermitError::Revoked,
        })?;
        if current.retired {
            return Err(PermitError::Revoked);
        }
        Ok(present(FeedbackAccess {
            copy: self.issued.copy == current.copy,
            window: self.issued.window == current.window,
            declared_window: self.issued.declared_window == current.declared_window,
            notification: self.issued.notification == current.notification,
        }))
    }

    pub(crate) fn try_retry(&self, channel: FeedbackChannel, present: impl FnOnce()) -> bool {
        self.present(|access| {
            let permitted = match channel {
                FeedbackChannel::Copy => access.copy,
                FeedbackChannel::Notification => access.notification,
                // A user may explicitly reopen a failed window in the task center.
                FeedbackChannel::Window => true,
            };
            if permitted {
                present();
            }
            permitted
        }) == Ok(true)
    }
}
impl ActivityRevisions {
    pub(super) fn changed(&self, tasks: bool, events: bool) {
        use std::sync::atomic::Ordering;
        if tasks {
            self.tasks.fetch_add(1, Ordering::Release);
        }
        if events {
            self.events.fetch_add(1, Ordering::Release);
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Preferences {
    pub permit: FeedbackPermit,
    pub feedback: String,
    pub notify: bool,
    pub detail_days: i64,
    pub risk: RiskPolicy,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            permit: FeedbackPermit::default(),
            feedback: "auto".into(),
            notify: false,
            detail_days: 0,
            risk: RiskPolicy::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RiskPolicy {
    #[default]
    Allow,
    Confirm,
    Deny,
}

impl RiskPolicy {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Confirm => "confirm",
            Self::Deny => "deny",
        }
    }
}

impl Preferences {
    pub(crate) fn apply_committed(&mut self, change: PolicyChange) {
        match change {
            PolicyChange::Retention(days) => self.detail_days = days,
            PolicyChange::Risk(value) => self.risk = value,
        }
    }
}

pub(crate) enum PolicyChange {
    Risk(RiskPolicy),
    Retention(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum FeedbackChannel {
    Copy,
    Window,
    Notification,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub(crate) enum FeedbackStatus {
    NoFailure = 0,
    Retryable = 1,
    // The v9 copy_failed INTEGER originally contained only 0 or 1.
    UnsupportedText = 2,
    ClearedWithoutCopy = 3,
}

impl FeedbackStatus {
    pub(crate) fn retryable(self) -> bool {
        matches!(self, Self::Retryable | Self::ClearedWithoutCopy)
    }
}

#[derive(Clone)]
pub(crate) struct ForceStopEvidence {
    pub runtime: String,
    pub generation: u64,
    pub pid: u32,
}

/// Expiry can occur between the in-memory check and registration in the outbox.
#[derive(Debug)]
pub(crate) struct DeliveryExpired;

impl std::fmt::Display for DeliveryExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(lesportal_ui::zh!("feedback.historyExpired"))
    }
}

impl std::error::Error for DeliveryExpired {}

#[derive(Clone)]
pub(crate) struct TaskRow {
    pub plugin: String,
    pub action: String,
    pub config: Option<String>,
    pub id: String,
    pub root: String,
    pub parent: Option<String>,
    pub status: String,
    pub code: Option<String>,
    pub delivery: String,
    pub saved_feedback: Option<String>,
    pub(crate) visibility: Option<SessionResult>,
    expires: Option<i64>,
    detail_expired: bool,
    pub copy_status: FeedbackStatus,
    pub window_failed: bool,
    pub notification_failed: bool,
    pub force_stop: Option<ForceStopEvidence>,
    pub timestamp: i64,
    pub local_time: String,
    pub detail: Option<String>,
}

#[derive(Default)]
struct ResultExpiry {
    live: BTreeMap<String, Weak<AtomicBool>>,
    next_prune: usize,
}

impl ResultExpiry {
    fn watch(&mut self, id: &str, expired: bool) -> Arc<AtomicBool> {
        if let Some(flag) = self.live.get(id).and_then(Weak::upgrade) {
            if expired {
                flag.store(true, Ordering::Release);
            }
            return flag;
        }
        if self.live.len() >= self.next_prune {
            self.live.retain(|_, flag| flag.strong_count() != 0);
            self.next_prune = self.live.len().saturating_mul(2).max(256);
        }
        let flag = Arc::new(AtomicBool::new(expired));
        self.live.insert(id.into(), Arc::downgrade(&flag));
        flag
    }
}

// Executions submitted under the same retention policy share an upper bound.
// Extending the policy starts a new group so older results never regain lifetime.
struct RetentionLimits {
    current: Arc<AtomicI64>,
    earlier: Vec<Weak<AtomicI64>>,
}

impl Default for RetentionLimits {
    fn default() -> Self {
        Self {
            current: Arc::new(AtomicI64::new(30)),
            earlier: Vec::new(),
        }
    }
}

impl RetentionLimits {
    fn limit(&mut self, days: i64) {
        self.earlier.retain(|weak| {
            if let Some(limit) = weak.upgrade() {
                limit.fetch_min(days, Ordering::Release);
                true
            } else {
                false
            }
        });
        if self.current.fetch_min(days, Ordering::AcqRel) < days {
            self.earlier.push(Arc::downgrade(&self.current));
            self.current = Arc::new(AtomicI64::new(days));
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SessionResult {
    submitted: i64,
    expires: Option<i64>,
    days_limit: Arc<AtomicI64>,
    expired: Arc<AtomicBool>,
}

impl PartialEq for SessionResult {
    fn eq(&self, other: &Self) -> bool {
        self.submitted == other.submitted
            && self.expires == other.expires
            && Arc::ptr_eq(&self.days_limit, &other.days_limit)
            && Arc::ptr_eq(&self.expired, &other.expired)
    }
}

impl SessionResult {
    fn deadline(&self) -> Option<i64> {
        let days = self.days_limit.load(Ordering::Acquire);
        if days < 0 {
            return Some(0); // Clearing history includes session-only and unfinished results.
        }
        self.expires
            .map(|at| at.min(self.submitted.saturating_add(days * 86400)))
    }

    pub(crate) fn current(&self) -> bool {
        self.current_at(std::time::SystemTime::now())
    }

    fn current_at(&self, now: std::time::SystemTime) -> bool {
        if self.deadline().is_some_and(|at| {
            now.duration_since(std::time::UNIX_EPOCH)
                .map_or(true, |t| i128::from(t.as_secs()) >= i128::from(at))
        }) {
            self.expired.store(true, Ordering::Release);
        }
        !self.expired.load(Ordering::Acquire)
    }

    pub(crate) fn expires_at(&self) -> Option<std::time::SystemTime> {
        let seconds = u64::try_from(self.deadline()?).ok()?;
        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(seconds))
    }
}

#[cfg(test)]
mod expiry_tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn natural_or_persisted_expiry_survives_a_clock_rollback() -> CatalogResult<()> {
        let root = tempfile::tempdir()?;
        let catalog = Catalog::open(root.path())?;
        let db = catalog.connection()?;
        const PLUGIN: &str = "org.lesportal.example";
        let manifest = include_bytes!("../../../../examples/process-plugin/package/manifest.json");
        db.execute("INSERT INTO installations(plugin_id,manifest,content_hash,source) VALUES(?1,?2,'hash','source')", params![PLUGIN, manifest.as_slice()])?;
        catalog.set_activity_policy(PLUGIN, "hash", "source", &PolicyChange::Retention(1))?;
        let packages = catalog.list()?;
        let submit = |id| {
            catalog.record_submission(
                &mut None,
                PLUGIN,
                &packages[0].manifest.actions[0],
                id,
                id,
                None,
                None,
                &json!({}),
            )
        };
        let (_, timed) = submit("timed")?;
        let (_, erased) = submit("erased")?;
        let (_, unaffected) = submit("unaffected")?;
        let at = timed.expires_at().unwrap();
        let before = at - Duration::from_secs(1);
        assert!(timed.current_at(before));
        assert!(!timed.current_at(at));
        assert!(!timed.current_at(before));
        // Physical cleanup can happen before any live view observes the deadline.
        let cached = catalog.task_rows(Some(PLUGIN))?;
        db.execute(
            "UPDATE task_history SET expires=unixepoch()-1 WHERE id='erased'",
            [],
        )?;
        catalog.maintain_detail_expiry(&db)?;
        assert!(!erased.current_at(UNIX_EPOCH));
        assert!(
            !cached
                .iter()
                .find(|row| row.id == "erased")
                .unwrap()
                .session_feedback_current()
        );
        assert!(unaffected.current_at(before));
        Ok(())
    }
}

impl TaskRow {
    pub(crate) fn channel_failed(&self, channel: FeedbackChannel) -> bool {
        match channel {
            FeedbackChannel::Copy => self.copy_status.retryable(),
            FeedbackChannel::Window => self.window_failed,
            FeedbackChannel::Notification => self.notification_failed,
        }
    }

    pub(crate) fn session_feedback_current(&self) -> bool {
        !self.detail_expired && self.visibility.as_ref().is_some_and(SessionResult::current)
    }

    pub(crate) fn detail_current(&self) -> bool {
        self.expires.is_some() && self.visibility.as_ref().is_some_and(SessionResult::current)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Binding {
    pub plugin: String,
    pub action: String,
    pub contract: String,
    pub key: String,
    pub config: Option<String>,
    pub use_saved: bool,
}
pub(crate) enum DiagnosticEvent {
    Host(&'static str),
    ProcessExit(crate::session::ProcessExitDiagnostic),
    Plugin {
        level: String,
        code: String,
        execution: Option<String>,
    },
}

#[derive(Clone)]
pub(crate) struct Diagnostic {
    pub plugin: String,
    pub time: i64,
    pub code: String,
    pub origin: String,
    pub level: String,
    pub execution: Option<String>,
}

pub(super) fn migrate(db: &Connection) -> CatalogResult<()> {
    db.execute_batch(
        "CREATE TABLE activity_preferences(
            plugin_id TEXT PRIMARY KEY NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
            detail_days INTEGER NOT NULL DEFAULT 0 CHECK(detail_days BETWEEN 0 AND 30),
            risk TEXT NOT NULL DEFAULT 'confirm' CHECK(risk IN ('confirm','allow','deny')));
         CREATE TABLE action_bindings(
            plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
            action_id TEXT NOT NULL, contract TEXT NOT NULL, chord TEXT NOT NULL UNIQUE,
            PRIMARY KEY(plugin_id,action_id));
         CREATE TABLE task_history(
            id TEXT PRIMARY KEY NOT NULL, plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
            action_id TEXT NOT NULL, root TEXT NOT NULL, parent TEXT, status TEXT NOT NULL, code TEXT,
            submitted INTEGER NOT NULL DEFAULT(unixepoch()), finished INTEGER,
            detail_input TEXT, detail_output TEXT, expires INTEGER,
            delivery TEXT NOT NULL DEFAULT 'none', attempts INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE delivery_outbox(id TEXT PRIMARY KEY NOT NULL REFERENCES task_history(id) ON DELETE CASCADE,directory TEXT NOT NULL,payload BLOB NOT NULL);
         CREATE INDEX task_plugin_time ON task_history(plugin_id,submitted);
         CREATE INDEX task_expiry ON task_history(expires) WHERE expires IS NOT NULL;
         CREATE TABLE diagnostic_events(
            plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
            stamp INTEGER NOT NULL DEFAULT(unixepoch()), category TEXT NOT NULL,
            origin TEXT NOT NULL DEFAULT 'host', level TEXT NOT NULL DEFAULT 'info', execution TEXT);"
    )?;
    Ok(())
}

pub(super) fn migrate_risk_defaults(db: &Connection) -> CatalogResult<()> {
    // Older rows used the same 'confirm' for a manual choice and for unrelated
    // feedback edits. Preserve those rows. With no row the plugin uses the default.
    db.execute_batch(
        "CREATE TABLE activity_preferences_v11(
            plugin_id TEXT PRIMARY KEY NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
            detail_days INTEGER NOT NULL DEFAULT 0 CHECK(detail_days BETWEEN 0 AND 30),
            risk_override TEXT CHECK(risk_override IN ('confirm','deny')),
            feedback TEXT NOT NULL DEFAULT 'auto', notify INTEGER NOT NULL DEFAULT 1,
            feedback_hash TEXT, feedback_source TEXT);
         INSERT INTO activity_preferences_v11
            (plugin_id,detail_days,risk_override,feedback,notify,feedback_hash,feedback_source)
            SELECT plugin_id,detail_days,NULLIF(risk,'allow'),feedback,notify,feedback_hash,feedback_source
            FROM activity_preferences;
         DROP TABLE activity_preferences;
         ALTER TABLE activity_preferences_v11 RENAME TO activity_preferences;
         PRAGMA user_version=11;",
    )?;
    Ok(())
}

fn redact(value: &Value) -> Value {
    match value {
        Value::Object(obj) => Value::Object(
            obj.iter()
                .map(|(k, v)| {
                    let name = k.to_lowercase();
                    let protected = [
                        "password",
                        "secret",
                        "token",
                        "credential",
                        "apikey",
                        "api_key",
                        "authorization",
                        "密码",
                        "密钥",
                    ]
                    .iter()
                    .any(|s| name.contains(s));
                    (
                        k.clone(),
                        if protected {
                            Value::String("〈已隐藏〉".into())
                        } else {
                            redact(v)
                        },
                    )
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact).collect()),
        _ => value.clone(),
    }
}

impl Catalog {
    fn feedback_scope(&self, plugin: &str) -> Arc<RwLock<FeedbackVersions>> {
        let mut scopes = self.activity_revisions.feedback_scopes.lock().unwrap();
        scopes.entry(plugin.to_owned()).or_default().clone()
    }

    fn feedback_permit(&self, plugin: &str) -> FeedbackPermit {
        let scope = self.feedback_scope(plugin);
        let issued = *scope.read().unwrap();
        FeedbackPermit {
            scope: Arc::downgrade(&scope),
            issued,
        }
    }

    // Clear/replacement retires the installation. Settings only advance the channels revoked
    // by that change. Hold the scope across commit so the UI can finish an admitted delivery.
    pub(super) fn commit_feedback_change(
        &self,
        plugin: &str,
        tx: rusqlite::Transaction<'_>,
    ) -> rusqlite::Result<()> {
        self.commit_feedback_update(plugin, tx, |versions| versions.retired = true)
    }

    pub(super) fn commit_feedback_update(
        &self,
        plugin: &str,
        tx: rusqlite::Transaction<'_>,
        committed: impl FnOnce(&mut FeedbackVersions),
    ) -> rusqlite::Result<()> {
        let scope = self.feedback_scope(plugin);
        let mut versions = scope.write().unwrap();
        let mut scopes = self.activity_revisions.feedback_scopes.lock().unwrap();
        tx.commit()?;
        committed(&mut versions);
        if versions.retired {
            scopes.remove(plugin);
        }
        Ok(())
    }

    fn result_days_limit(&self, plugin: &str) -> Arc<AtomicI64> {
        self.activity_revisions
            .retention
            .lock()
            .unwrap()
            .entry(plugin.to_owned())
            .or_default()
            .current
            .clone()
    }

    pub(crate) fn activity_revisions(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering;
        (
            self.activity_revisions.tasks.load(Ordering::Acquire),
            self.activity_revisions.events.load(Ordering::Acquire),
        )
    }
    pub(crate) fn activity_preferences(
        &self,
        packages: &[super::InstalledPackage],
    ) -> CatalogResult<BTreeMap<String, Preferences>> {
        // Capture the generation before reading policy. A concurrent replacement or
        // revocation then invalidates this snapshot even if the UI still owns it.
        let mut permits: BTreeMap<_, _> = packages
            .iter()
            .map(|package| {
                (
                    package.manifest.plugin_id.as_str(),
                    (package, self.feedback_permit(&package.manifest.plugin_id)),
                )
            })
            .collect();
        let db = self.connection()?;
        let mut stmt = db.prepare("SELECT i.plugin_id,coalesce(p.detail_days,0),p.risk_override,
            CASE WHEN p.feedback != 'copy' OR (p.feedback_hash = i.content_hash AND p.feedback_source = i.source) THEN p.feedback ELSE 'auto' END,
            coalesce(p.notify,0),i.state,i.content_hash,i.source
            FROM installations i LEFT JOIN activity_preferences p USING(plugin_id)")?;
        Ok(stmt
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let (state, hash, source): (String, String, String) =
                    (r.get(5)?, r.get(6)?, r.get(7)?);
                let permit = permits
                    .remove(id.as_str())
                    .filter(|(package, _)| {
                        state == "installed"
                            && package.content_hash == hash
                            && package.source == source
                    })
                    .map(|(_, permit)| permit)
                    .unwrap_or_default();
                let risk = match r.get::<_, Option<String>>(2)?.as_deref() {
                    None => RiskPolicy::Allow,
                    Some("deny") => RiskPolicy::Deny,
                    Some(_) => RiskPolicy::Confirm,
                };
                Ok((
                    id,
                    Preferences {
                        permit,
                        feedback: r.get(3)?,
                        notify: r.get(4)?,
                        detail_days: r.get(1)?,
                        risk,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
    #[cfg(test)]
    pub(crate) fn set_activity_policy(
        &self,
        id: &str,
        hash: &str,
        source: &str,
        change: &PolicyChange,
    ) -> CatalogResult<()> {
        self.set_activity_policy_with(id, hash, source, change, |tx| tx.commit())
    }

    pub(crate) fn set_activity_policy_with(
        &self,
        id: &str,
        hash: &str,
        source: &str,
        change: &PolicyChange,
        commit_risk: impl FnOnce(rusqlite::Transaction<'_>) -> rusqlite::Result<()>,
    ) -> CatalogResult<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let matches: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM installations WHERE plugin_id=?1 AND content_hash=?2 AND source=?3 AND state='installed')",
            params![id, hash, source], |row| row.get(0),
        )?;
        if !matches {
            return Err("插件安装已改变，请在当前版本的设置页重新选择。".into());
        }
        let days = match change {
            PolicyChange::Risk(risk) => {
                tx.execute(
                    "INSERT INTO activity_preferences(plugin_id,risk_override) VALUES (?1,?2)
                     ON CONFLICT(plugin_id) DO UPDATE SET risk_override=excluded.risk_override",
                    params![id, (*risk != RiskPolicy::Allow).then_some(risk.as_str())],
                )?;
                commit_risk(tx)?;
                return Ok(());
            }
            PolicyChange::Retention(days) if (0..=30).contains(days) => *days,
            _ => return Err("无效的历史期限或风险策略".into()),
        };
        tx.execute("INSERT INTO activity_preferences(plugin_id,detail_days) VALUES (?1,?2) ON CONFLICT(plugin_id) DO UPDATE SET detail_days=excluded.detail_days",params![id,days])?;
        tx.execute("UPDATE task_history SET expires=min(expires,submitted+?2*86400) WHERE plugin_id=?1 AND expires IS NOT NULL",params![id,days])?;
        let mut retention = self.activity_revisions.retention.lock().unwrap();
        let (_, expired) = self.expire_details(&tx)?;
        self.commit_feedback_update(id, tx, |_| {
            for flag in expired {
                flag.store(true, Ordering::Release);
            }
            if let Some(limits) = retention.get_mut(id) {
                limits.limit(days);
            }
            self.activity_revisions
                .retention_revision
                .fetch_add(1, Ordering::Release);
        })?;
        self.activity_revisions.changed(true, false);
        Ok(())
    }
    fn expire_details(&self, db: &Connection) -> rusqlite::Result<(usize, Vec<Arc<AtomicBool>>)> {
        let mut update = db.prepare("UPDATE task_history SET detail_input=NULL,detail_output=NULL,expires=NULL,detail_expired=1 WHERE expires<=unixepoch() RETURNING id")?;
        let mut rows = update.query([])?;
        let mut expired = Vec::new();
        let mut count = 0;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            if let Some(flag) = self
                .activity_revisions
                .result_expiry
                .lock()
                .unwrap()
                .live
                .get(&id)
                .and_then(Weak::upgrade)
            {
                expired.push(flag);
            }
            count += 1;
        }
        Ok((count, expired))
    }
    pub(crate) fn reopen_tasks(&self) -> CatalogResult<()> {
        let db = self.connection()?;
        db.execute("UPDATE task_history SET status='结果待确认',code='HOST_RESTARTED',finished=unixepoch() WHERE finished IS NULL",[])?;
        self.expire_committed(&db)?;
        self.activity_revisions.changed(true, false);
        Ok(())
    }

    fn expire_committed(&self, db: &Connection) -> rusqlite::Result<usize> {
        // A history reader may already have queried the old rows. Order token
        // attachment against erasure just as we do for an explicit history clear.
        let _guard = self.activity_revisions.retention.lock().unwrap();
        let (count, expired) = self.expire_details(db)?;
        if count != 0 {
            for flag in expired {
                flag.store(true, Ordering::Release);
            }
            self.activity_revisions
                .retention_revision
                .fetch_add(1, Ordering::Release);
        }
        Ok(count)
    }
    // Platform AI has no installation or feedback policy. Keep trace metadata only.
    pub(crate) fn record_ai_task(
        &self,
        id: &str,
        action: &str,
        root: &str,
        parent: Option<&str>,
    ) -> CatalogResult<()> {
        self.connection()?.execute(
            "INSERT INTO task_history(id,action_id,root,parent,status) VALUES(?1,?2,?3,?4,'执行中')",
            params![id,action,root,parent],
        )?;
        self.activity_revisions.changed(true, false);
        Ok(())
    }

    pub(crate) fn finish_ai_task(
        &self,
        id: &str,
        error: Option<&str>,
        diagnostics: &[&str],
    ) -> CatalogResult<()> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let status = match error {
            None => "已完成",
            Some("AI_CANCELLED") => "已取消",
            Some(_) => "失败",
        };
        tx.execute(
            "UPDATE task_history SET status=?2,code=?3,finished=unixepoch()
            WHERE id=?1 AND plugin_id IS NULL AND finished IS NULL",
            params![id, status, error],
        )?;
        for code in diagnostics {
            tx.execute("INSERT INTO diagnostic_events(category,origin,level,execution) VALUES(?1,'host','error',?2)",params![code,id])?;
        }
        tx.commit()?;
        self.activity_revisions
            .changed(true, !diagnostics.is_empty());
        Ok(())
    }

    pub(crate) fn record_submission<'a>(
        &self,
        cached: &mut Option<Connection>,
        plugin: &str,
        action: &lesportal_protocol::ActionDefinition,
        execution: &str,
        root: &str,
        parent: Option<&str>,
        config: Option<&str>,
        input: impl Into<Option<&'a Value>>,
    ) -> Result<(i64, SessionResult), String> {
        let input = input.into();
        let mut run = || -> CatalogResult<(i64, SessionResult)> {
            let db = self.submission_connection(cached)?;
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let days: i64 = tx.query_row(
                "SELECT coalesce((SELECT detail_days FROM activity_preferences WHERE plugin_id=?1),0)",
                [plugin], |r| r.get(0),
            )?;
            let days = if input.is_none() { 0 } else { days };
            let detail = input
                .filter(|v| days > 0 && !action.input.contains_sensitive_value(v))
                .map(|v| redact(v).to_string());
            // Keep the policy group and submission in the same SQLite writer interval.
            let days_limit = self.result_days_limit(plugin);
            let receipt = tx.query_row("INSERT INTO task_history(id,plugin_id,action_id,root,parent,status,detail_input,expires,config_id,origin_hash,origin_source)
                SELECT ?1,plugin_id,?3,?4,?5,'等待调度',?6,CASE WHEN ?7>0 THEN unixepoch()+?7*86400 END,?8,content_hash,source
                FROM installations WHERE plugin_id=?2 RETURNING rowid, submitted, expires",
                params![execution,plugin,action.action_id,root,parent,detail,days,config],
                |row| Ok((row.get(0)?, SessionResult { submitted: row.get(1)?, expires: row.get(2)?, days_limit,
                    expired: self.activity_revisions.result_expiry.lock().unwrap().watch(execution, false) })),
            ).optional()?.ok_or("对应插件已移除，无法登记动作。")?;
            tx.commit()?;
            self.activity_revisions.changed(true, false);
            Ok(receipt)
        };
        run().map_err(|error| {
            let busy = error
                .downcast_ref::<rusqlite::Error>()
                .and_then(|e| e.sqlite_error_code())
                .is_some_and(|code| {
                    matches!(
                        code,
                        rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                    )
                });
            if busy {
                "STORAGE_BUSY · 任务数据库正忙，本次动作未派发。请稍后重试。".into()
            } else {
                format!("登记动作失败：{error}")
            }
        })
    }

    pub(crate) fn submission_failed(
        &self,
        cached: &mut Option<Connection>,
        execution: &str,
    ) -> CatalogResult<()> {
        self.submission_connection(cached)?.execute(
            "UPDATE task_history SET status='调度失败',code='DISPATCH_FAILED',finished=unixepoch() WHERE id=?1 AND finished IS NULL",
            [execution],
        )?;
        self.activity_revisions.changed(true, false);
        Ok(())
    }

    pub(crate) fn observe_executions(
        &self,
        plugin: &str,
        snapshot: &SessionSnapshot,
    ) -> CatalogResult<()> {
        if snapshot.executions.is_empty() {
            return Ok(());
        }
        let _history = crate::performance::Stage::HistoryPersist.timer();
        let mut db = self.connection_with_timeout(std::time::Duration::ZERO)?;
        let tx = db.transaction()?;
        let mut changed = false;
        let mut diagnostic = false;
        for e in &snapshot.executions {
            // Only durable states can advance the history. Uncertain outcomes may still be reconciled.
            let (status, code, terminal, output) = match &e.state {
                ExecutionState::Pending => ("等待调度", None, false, None),
                ExecutionState::Running => ("执行中", None, false, None),
                ExecutionState::Succeeded(value) => ("已完成", None, true, Some(value)),
                ExecutionState::Failed {
                    namespace, code, ..
                } if namespace == "platform" && code == "DISPATCH_FAILED" => {
                    ("调度失败", Some(code.as_str()), true, None)
                }
                ExecutionState::Failed { code, .. } => ("失败", Some(code.as_str()), true, None),
                ExecutionState::Interrupted => ("异常中断", Some("PROCESS_EXITED"), true, None),
                ExecutionState::ForceStopped => ("强制中断", Some("FORCE_STOPPED"), true, None),
                ExecutionState::OutcomeUnknown => {
                    ("结果待确认", Some("OUTCOME_UNKNOWN"), false, None)
                }
                ExecutionState::Queued => ("已排队", None, false, None),
                ExecutionState::CancelRequested => ("已请求取消", None, false, None),
                ExecutionState::Cancelled | ExecutionState::InteractionDismissed => {
                    ("已取消", None, true, None)
                }
            };
            let code = code.map(|s| {
                if s.len() <= 80
                    && s.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                {
                    s
                } else {
                    "PLUGIN_ERROR"
                }
            });
            let meta:Option<(String,Option<i64>)>=tx.query_row("SELECT status,expires FROM task_history WHERE id=?1 AND plugin_id=?2 AND finished IS NULL",params![e.id,plugin],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
            if let Some((old, expiry)) = meta
                && old != status
            {
                changed = true;
                let detail = if expiry.is_some()
                    && let Some(output) = output
                {
                    let raw: Vec<u8> = tx.query_row(
                        "SELECT manifest FROM installations WHERE plugin_id=?1",
                        [plugin],
                        |r| r.get(0),
                    )?;
                    let manifest = lesportal_protocol::Manifest::parse(&raw)?;
                    manifest
                        .actions
                        .iter()
                        .find(|a| {
                            a.action_id == e.action_id && !a.output.contains_sensitive_value(output)
                        })
                        .map(|_| redact(output).to_string())
                } else {
                    None
                };
                if let Some(category) = code {
                    diagnostic = true;
                    tx.execute(
                        "INSERT INTO diagnostic_events(plugin_id,category,origin,level,execution)
                        VALUES(?1,?2,'host','error',?3)",
                        params![plugin, category, e.id],
                    )?;
                }
                let force = if e.state == ExecutionState::ForceStopped
                    && snapshot.confirmed_force_for(&e.id)
                {
                    snapshot.process
                } else {
                    None
                };
                let force_generation = force
                    .map(|_| i64::try_from(snapshot.generation))
                    .transpose()?;
                tx.execute(
                    "UPDATE task_history SET status=?2,code=?3,finished=CASE WHEN ?4 THEN unixepoch() END,
                     detail_output=CASE WHEN expires>unixepoch() THEN ?5 END,
                     force_runtime=?6,force_generation=?7,force_pid=?8 WHERE id=?1",
                    params![e.id, status, code, terminal, detail,
                        force.map(|_| &snapshot.runtime_id), force_generation, force.map(|p| p.pid)],
                )?;
            }
        }
        tx.commit()?;
        self.activity_revisions.changed(changed, diagnostic);
        Ok(())
    }
    pub(crate) fn write_feedback_outcomes(
        &self,
        receipts: &BTreeMap<(String, FeedbackChannel), FeedbackStatus>,
        final_attempt: bool,
    ) -> CatalogResult<()> {
        self.validate_database_paths(true)?;
        let mut db = self.open_connection(if final_attempt {
            std::time::Duration::from_secs(3)
        } else {
            std::time::Duration::ZERO
        })?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for ((execution, channel), status) in receipts {
            let update = match channel {
                FeedbackChannel::Copy => "UPDATE task_history SET copy_failed=?2 WHERE id=?1",
                FeedbackChannel::Window => "UPDATE task_history SET window_failed=?2 WHERE id=?1",
                FeedbackChannel::Notification => {
                    "UPDATE task_history SET notification_failed=?2 WHERE id=?1"
                }
            };
            tx.prepare_cached(update)?
                .execute(params![execution, *status as i64])?;
        }
        tx.commit()?;
        self.activity_revisions.changed(true, false);
        Ok(())
    }

    pub(crate) fn maintain_detail_expiry(&self, db: &Connection) -> CatalogResult<Option<i64>> {
        let earliest = || {
            db.query_row(
                "SELECT min(expires),unixepoch() FROM task_history WHERE expires IS NOT NULL",
                [],
                |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, i64>(1)?)),
            )
        };
        let (next, now) = earliest()?;
        if next.is_none_or(|at| at > now) {
            return Ok(next);
        }
        // Queries hide expired details immediately. Physical erasure can retry
        // after another writer without delaying the library command queue.
        db.busy_timeout(std::time::Duration::ZERO)?;
        match self.expire_committed(db) {
            Ok(count) => {
                self.activity_revisions.changed(count != 0, false);
                Ok(earliest()?.0)
            }
            Err(e)
                if matches!(
                    e.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                ) =>
            {
                let future: Option<i64> = db.query_row(
                    "SELECT min(expires) FROM task_history WHERE expires>?1",
                    [now],
                    |r| r.get(0),
                )?;
                let retry = now + 15;
                Ok(Some(future.map_or(retry, |at| at.min(retry))))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn load_task_detail(db: &Connection, task: &mut TaskRow) -> CatalogResult<()> {
        if task.detail_current() {
            task.detail = db
                .query_row(
                    "SELECT coalesce(detail_input,'') || ' → ' || coalesce(detail_output,'')
                 FROM task_history WHERE id=?1 AND expires>unixepoch() AND detail_expired=0",
                    [&task.id],
                    |row| row.get(0),
                )
                .optional()?;
        }
        Ok(())
    }

    const TASK_PAGE_SIZE: usize = 200;
    const FEEDBACK_FAILED: &str = "(window_failed OR notification_failed OR copy_failed)";

    fn task_source_condition(filter: Option<&str>) -> &'static str {
        match filter {
            Some(super::ai::AI_SERVICE) => "plugin_id IS NULL AND ?1 IS NOT NULL",
            Some(_) => "plugin_id=?1",
            None => "?1 IS NULL",
        }
    }

    // Feedback pages can extend far beyond the report. Limit by source and
    // recency first, then count the tasks hidden by this status (not by paging).
    pub(crate) fn feedback_report_counts(
        db: &Connection,
        filter: Option<&str>,
    ) -> CatalogResult<(usize, usize)> {
        let sql = format!(
            "SELECT count(*), count(*) FILTER (WHERE NOT failed)
             FROM (SELECT {} AS failed FROM task_history WHERE {}
                   ORDER BY submitted DESC,rowid DESC LIMIT ?2)",
            Self::FEEDBACK_FAILED,
            Self::task_source_condition(filter),
        );
        let counts = db.query_row(&sql, params![filter, Self::TASK_PAGE_SIZE as i64], |row| {
            Ok((
                row.get::<_, u32>(0)? as usize,
                row.get::<_, u32>(1)? as usize,
            ))
        })?;
        Ok(counts)
    }

    pub(crate) fn task_rows(&self, filter: Option<&str>) -> CatalogResult<Vec<TaskRow>> {
        self.task_page(&self.connection()?, filter, None)
            .map(|(rows, _)| rows)
    }

    pub(crate) fn task_page(
        &self,
        db: &Connection,
        filter: Option<&str>,
        failed_page: Option<u32>,
    ) -> CatalogResult<(Vec<TaskRow>, bool)> {
        loop {
            let revision = self
                .activity_revisions
                .retention_revision
                .load(Ordering::Acquire);
            let mut rows = Self::query_tasks(db, filter, failed_page, None)?;
            let mut groups = self.activity_revisions.retention.lock().unwrap();
            // Do not attach fresh lifetimes to an old database snapshot across a clear.
            if self
                .activity_revisions
                .retention_revision
                .load(Ordering::Acquire)
                != revision
            {
                continue;
            }
            let more = rows.len() > Self::TASK_PAGE_SIZE;
            rows.truncate(Self::TASK_PAGE_SIZE);
            let mut expiry = self.activity_revisions.result_expiry.lock().unwrap();
            for task in &mut rows {
                task.visibility = Some(SessionResult {
                    expired: expiry.watch(&task.id, task.detail_expired),
                    submitted: task.timestamp,
                    expires: task.expires,
                    days_limit: groups
                        .entry(task.plugin.clone())
                        .or_default()
                        .current
                        .clone(),
                });
            }
            return Ok((rows, more));
        }
    }

    pub(crate) fn feedback_task(
        &self,
        plugin: &str,
        id: &str,
        channel: FeedbackChannel,
    ) -> CatalogResult<(TaskRow, FeedbackPermit)> {
        let scope = self.feedback_permit(plugin);
        let days_limit = self.result_days_limit(plugin);
        let expired = self
            .activity_revisions
            .result_expiry
            .lock()
            .unwrap()
            .watch(id, false);
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let mut task = Self::query_tasks(&tx, None, None, Some(id))?
            .pop()
            .filter(|row| row.plugin == plugin)
            .ok_or("该执行已清理。")?;
        if channel == FeedbackChannel::Copy && task.copy_status == FeedbackStatus::UnsupportedText {
            return Err(lesportal_ui::zh!("feedback.copyUnsupported").into());
        }
        if !task.channel_failed(channel) {
            return Err("此渠道已完成投递。".into());
        }
        match channel {
            FeedbackChannel::Copy => {
                let allowed: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM task_history t JOIN installations i USING(plugin_id)
                     JOIN activity_preferences p USING(plugin_id) WHERE t.id=?1 AND i.state='installed'
                     AND t.origin_hash=i.content_hash AND t.origin_source=i.source AND p.feedback='copy'
                     AND p.feedback_hash=i.content_hash AND p.feedback_source=i.source)",
                    [id], |r| r.get(0),
                )?;
                if !allowed {
                    return Err(lesportal_ui::zh!("feedback.copyDisabled").into());
                }
            }
            FeedbackChannel::Notification => {
                let allowed: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM activity_preferences WHERE plugin_id=?1 AND notify)",
                    [plugin],
                    |r| r.get(0),
                )?;
                if !allowed {
                    return Err(lesportal_ui::zh!("feedback.notificationDisabled").into());
                }
            }
            FeedbackChannel::Window => {}
        }
        if task.detail_expired {
            expired.store(true, Ordering::Release);
        }
        task.visibility = Some(SessionResult {
            expired,
            submitted: task.timestamp,
            expires: task.expires,
            days_limit,
        });
        if channel != FeedbackChannel::Notification && task.detail_current() {
            task.saved_feedback = tx.query_row(
                "SELECT CASE WHEN expires>unixepoch() THEN detail_output END FROM task_history WHERE id=?1",
                [id], |row| row.get(0),
            )?;
        }
        tx.commit()?;
        Ok((task, scope))
    }

    fn query_tasks(
        db: &Connection,
        filter: Option<&str>,
        failed_page: Option<u32>,
        id: Option<&str>,
    ) -> CatalogResult<Vec<TaskRow>> {
        // Use the primary key for individual retries and partial indexes for failed pages.
        let mut condition = match id {
            Some(_) => "id=?1",
            None => Self::task_source_condition(filter),
        }
        .to_owned();
        if failed_page.is_some() {
            condition.push_str(" AND ");
            condition.push_str(Self::FEEDBACK_FAILED);
        }
        let mut q = db.prepare(&format!("SELECT plugin_id,action_id,id,root,parent,status,code,delivery,submitted,
            config_id,window_failed,notification_failed,
            force_runtime,force_generation,force_pid,expires,copy_failed,detail_expired,
            strftime('%Y-%m-%d %H:%M:%S',submitted,'unixepoch','localtime') FROM task_history WHERE {condition}
            ORDER BY submitted DESC,rowid DESC LIMIT ?2 OFFSET ?3"))?;
        let limit = Self::TASK_PAGE_SIZE as i64 + i64::from(failed_page.is_some());
        let offset = i64::from(failed_page.unwrap_or(0)) * Self::TASK_PAGE_SIZE as i64;
        Ok(q.query_map(params![id.or(filter), limit, offset], |r| {
            Ok(TaskRow {
                plugin: r
                    .get::<_, Option<String>>(0)?
                    .unwrap_or_else(|| super::ai::AI_SERVICE.into()),
                action: r.get(1)?,
                id: r.get(2)?,
                root: r.get(3)?,
                parent: r.get(4)?,
                status: r.get(5)?,
                code: r.get(6)?,
                delivery: r.get(7)?,
                timestamp: r.get(8)?,
                detail: None,
                config: r.get(9)?,
                saved_feedback: None,
                visibility: None,
                expires: r.get(15)?,
                copy_status: match r.get::<_, i64>(16)? {
                    0 => FeedbackStatus::NoFailure,
                    2 => FeedbackStatus::UnsupportedText,
                    3 => FeedbackStatus::ClearedWithoutCopy,
                    _ => FeedbackStatus::Retryable,
                },
                detail_expired: r.get(17)?,
                local_time: r.get::<_, Option<String>>(18)?.unwrap_or_default(),
                window_failed: r.get(10)?,
                notification_failed: r.get(11)?,
                force_stop: match r.get::<_, Option<String>>(12)? {
                    Some(runtime) => Some(ForceStopEvidence {
                        runtime,
                        generation: {
                            let stored: i64 = r.get(13)?;
                            u64::try_from(stored)
                                .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(13, stored))?
                        },
                        pid: r.get(14)?,
                    }),
                    None => None,
                },
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub(crate) fn clear_history(
        &self,
        id: &str,
        cached: BTreeSet<String>,
    ) -> CatalogResult<BTreeSet<String>> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let mut deleted = BTreeSet::new();
        if id == super::ai::AI_SERVICE {
            tx.execute(
                "DELETE FROM task_history WHERE plugin_id IS NULL AND finished IS NOT NULL",
                [],
            )?;
            tx.execute("DELETE FROM diagnostic_events WHERE plugin_id IS NULL", [])?;
            tx.execute("DELETE FROM ai_setup_failures", [])?;
            self.commit_history_clear(id, tx)?;
            return Ok(deleted);
        }
        {
            let mut finished = tx.prepare("SELECT EXISTS(SELECT 1 FROM task_history WHERE id=?1 AND plugin_id=?2 AND finished IS NOT NULL)")?;
            for execution in cached {
                if finished.query_row(params![execution, id], |row| row.get::<_, bool>(0))? {
                    deleted.insert(execution);
                }
            }
        }
        tx.execute("UPDATE task_history SET detail_input=NULL,detail_output=NULL,expires=NULL,detail_expired=1 WHERE plugin_id=?1",[id])?;
        tx.execute(
            "DELETE FROM task_history WHERE plugin_id=?1 AND finished IS NOT NULL",
            [id],
        )?;
        tx.execute("DELETE FROM diagnostic_events WHERE plugin_id=?1", [id])?;
        self.commit_history_clear(id, tx)?;
        Ok(deleted)
    }

    pub(super) fn commit_history_clear(
        &self,
        id: &str,
        tx: rusqlite::Transaction<'_>,
    ) -> rusqlite::Result<()> {
        let mut retention = self.activity_revisions.retention.lock().unwrap();
        self.commit_feedback_update(id, tx, |versions| {
            versions.retired = true;
            if let Some(mut limits) = retention.remove(id) {
                limits.limit(-1);
            }
            self.activity_revisions
                .retention_revision
                .fetch_add(1, Ordering::Release);
        })?;
        self.activity_revisions.changed(true, true);
        Ok(())
    }
    pub(crate) fn write_diagnostics(
        &self,
        events: &[(String, DiagnosticEvent)],
    ) -> CatalogResult<()> {
        if events.is_empty() {
            return Ok(());
        }
        let mut db = self.connection_with_timeout(std::time::Duration::ZERO)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut inserted = 0;
        {
            let mut insert = tx.prepare("INSERT INTO diagnostic_events(plugin_id,category,origin,level,execution)
                SELECT plugin_id,?2,?3,?4,?5 FROM installations WHERE plugin_id=?1
                AND (?5 IS NULL OR EXISTS(SELECT 1 FROM task_history WHERE plugin_id=?1 AND id=?5))")?;
            for (id, event) in events {
                let (code, origin, level, execution) = match event {
                    DiagnosticEvent::Host(
                        code @ ("PLUGIN_FAILED"
                        | "ACTION_CONFIG_DELETE_FAILED"
                        | "SHORTCUT_BIND_FAILED"
                        | "SHORTCUT_CAPTURE_FAILED"),
                    ) => (*code, "host", "error", None),
                    DiagnosticEvent::Host(code) => (*code, "host", "info", None),
                    DiagnosticEvent::ProcessExit(exit) => {
                        (exit.category.as_str(), "host", exit.level, None)
                    }
                    DiagnosticEvent::Plugin {
                        code,
                        level,
                        execution,
                    } => {
                        if !matches!(level.as_str(), "info" | "warn" | "error")
                            || code.is_empty()
                            || code.len() > 64
                            || !code
                                .bytes()
                                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                        {
                            continue;
                        }
                        (
                            code.as_str(),
                            "plugin",
                            level.as_str(),
                            execution.as_deref(),
                        )
                    }
                };
                inserted += insert.execute(params![id, code, origin, level, execution])?;
            }
        }
        tx.commit()?;
        self.activity_revisions.changed(false, inserted != 0);
        Ok(())
    }

    pub(crate) fn events(db: &Connection, filter: Option<&str>) -> CatalogResult<Vec<Diagnostic>> {
        let mut q=db.prepare("SELECT plugin_id,stamp,category,origin,level,execution FROM diagnostic_events WHERE (?1 IS NULL OR plugin_id=?1 OR (plugin_id IS NULL AND ?1='host.ai')) ORDER BY rowid DESC LIMIT 200")?;
        Ok(q.query_map([filter], |r| {
            Ok(Diagnostic {
                plugin: r
                    .get::<_, Option<String>>(0)?
                    .unwrap_or_else(|| super::ai::AI_SERVICE.into()),
                time: r.get(1)?,
                code: r.get(2)?,
                origin: r.get(3)?,
                level: r.get(4)?,
                execution: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub(crate) fn export_report(
        &self,
        id: Option<&str>,
        directory: &std::path::Path,
        performance: Option<serde_json::Value>,
    ) -> CatalogResult<PathBuf> {
        let directory = super::package_files::local_directory(directory)?;
        self.maintain_detail_expiry(&self.connection()?)?;
        let tasks = self
            .task_rows(id)?
            .into_iter()
            .map(|r| {
                let force = r.force_stop.map(|f| {
                    json!({
                        "runtime": f.runtime, "generation": f.generation, "pid": f.pid,
                    })
                });
                json!({
                    "plugin": r.plugin, "action": r.action, "config": r.config, "execution": r.id,
                    "parent": r.parent, "root": r.root, "status": r.status, "code": r.code,
                    "delivery": r.delivery, "time": r.timestamp, "force_stop": force,
                })
            })
            .collect::<Vec<_>>();
        let events=Self::events(&self.connection()?, id)?.into_iter().map(|e|json!({"plugin":e.plugin,"time":e.time,"code":e.code,"origin":e.origin,"level":e.level,"execution":e.execution})).collect::<Vec<_>>();
        let mut temp = tempfile::NamedTempFile::new_in(&directory)?;
        let mut report = json!({"tasks": tasks, "events": events});
        if id.is_none()
            && let Some(performance) = performance
        {
            report["performance"] = performance;
        }
        serde_json::to_writer_pretty(&mut temp, &report)?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        let path = directory.join(format!(
            "LesPortal-diagnostics-{}.json",
            uuid::Uuid::new_v4()
        ));
        temp.persist_noclobber(&path)?;
        Ok(path)
    }
    pub(crate) fn bindings(&self) -> CatalogResult<Vec<Binding>> {
        Self::read_bindings(&self.connection()?)
    }

    fn read_bindings(db: &Connection) -> CatalogResult<Vec<Binding>> {
        let mut q = db.prepare(
            "SELECT plugin_id,action_id,contract,chord,NULLIF(config_id,''),use_saved FROM action_bindings ORDER BY chord",
        )?;
        Ok(q.query_map([], |r| {
            Ok(Binding {
                plugin: r.get(0)?,
                action: r.get(1)?,
                contract: r.get(2)?,
                key: r.get(3)?,
                config: r.get(4)?,
                use_saved: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub(super) fn clear_config_bindings(
        tx: &rusqlite::Transaction<'_>,
        target: &super::TargetId,
        keys: &[String],
    ) -> CatalogResult<Vec<Binding>> {
        let mut bindings = Self::read_bindings(tx)?;
        let affected = bindings.iter().filter(|b| target.owns_config_binding(b));
        // read_bindings returns chord order, as shown in the confirmation.
        if affected.clone().map(|b| &b.key).ne(keys) {
            return Err(lesportal_ui::zh!("shortcut.targetChanged").into());
        }
        for binding in affected {
            tx.execute(
                "DELETE FROM action_bindings WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3",
                params![
                    target.plugin,
                    target.action,
                    binding.config.as_deref().unwrap_or("")
                ],
            )?;
        }
        bindings.retain(|b| !target.owns_config_binding(b));
        Ok(bindings)
    }

    pub(crate) fn bind_action(
        &self,
        id: &str,
        action: &str,
        contract: &str,
        config: Option<&str>,
        use_saved: bool,
        key: Option<&str>,
    ) -> CatalogResult<Vec<Binding>> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(key) = key {
            super::script_catalog::require_script_target(&tx, id, action, config)?;
            tx.execute("INSERT INTO action_bindings(plugin_id,action_id,contract,chord,config_id,use_saved) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(plugin_id,action_id,config_id) DO UPDATE SET contract=excluded.contract,chord=excluded.chord,use_saved=excluded.use_saved",params![id,action,contract,key,config.unwrap_or(""),use_saved]).map_err(|e|format!("快捷键未保存，键位可能已被占用：{e}"))?;
        } else {
            tx.execute(
                "DELETE FROM action_bindings WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3",
                params![id, action, config.unwrap_or("")],
            )?;
        }
        // A failed read must roll back the change. Admission and shortcut
        // registration both use this same ordered set after commit.
        let bindings = Self::read_bindings(&tx)?;
        tx.commit()?;
        Ok(bindings)
    }
    pub(crate) fn deliver(
        &self,
        id: &str,
        new: Option<(&std::path::Path, &Value)>,
    ) -> CatalogResult<PathBuf> {
        if uuid::Uuid::parse_str(id)?.to_string() != id {
            return Err("执行标识无效".into());
        }
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let prior: String = tx.query_row(
            "SELECT delivery FROM task_history WHERE id=?1 AND status='已完成'",
            [id],
            |r| r.get(0),
        )?;
        if let Some((dir, value)) = new {
            if prior != "none" {
                return Err("已登记结果投递，使用原投递重试".into());
            }
            let dest = super::package_files::local_directory(dir)?;
            let bytes = crate::private_data::seal(&serde_json::to_vec_pretty(value)?)?;
            let inserted = tx.execute(
                "INSERT INTO delivery_outbox SELECT id,?2,?3 FROM task_history WHERE id=?1
                 AND NOT detail_expired AND (expires IS NULL OR expires>unixepoch())",
                params![id, dest.to_str().ok_or("目录名不是 Unicode")?, bytes],
            )?;
            if inserted == 0 {
                return Err(DeliveryExpired.into());
            }
        } else if prior != "failed" && prior != "delivering" {
            return Err("没有可重试的投递".into());
        }
        let (dir, blob): (String, Vec<u8>) = tx.query_row(
            "SELECT directory,payload FROM delivery_outbox WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        tx.execute(
            "UPDATE task_history SET delivery='delivering',attempts=attempts+1 WHERE id=?1",
            [id],
        )?;
        tx.commit()?;
        self.activity_revisions.changed(true, false);
        let write = || -> CatalogResult<PathBuf> {
            let dest = super::package_files::local_directory(std::path::Path::new(&dir))?;
            let _guard = super::package_files::directory_handle(&dest)?;
            let out = dest.join(format!("LesPortal-result-{id}.json"));
            let data = crate::private_data::open(&blob)?;
            let mut temp = tempfile::NamedTempFile::new_in(&dest)?;
            temp.write_all(&data)?;
            temp.flush()?;
            temp.as_file().sync_all()?;
            if let Err(err) = temp.persist_noclobber(&out) {
                if err.error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(err.error.into());
                }
                // A previous attempt may have written this exact result before its DB commit.
                use std::os::windows::fs::MetadataExt;
                let meta = fs::symlink_metadata(&out)?;
                if !meta.is_file()
                    || meta.file_attributes() & 0x400 != 0
                    || meta.len() != data.len() as u64
                    || fs::read(&out)? != data
                {
                    return Err(err.error.into());
                }
            }
            Ok(out)
        };
        let result = write();
        let tx = db.transaction()?;
        tx.execute(
            "UPDATE task_history SET delivery=?2 WHERE id=?1",
            params![
                id,
                if result.is_ok() {
                    "delivered"
                } else {
                    "failed"
                }
            ],
        )?;
        if result.is_ok() {
            tx.execute("DELETE FROM delivery_outbox WHERE id=?1", [id])?;
        }
        tx.commit()?;
        self.activity_revisions.changed(true, false);
        result
    }
}
