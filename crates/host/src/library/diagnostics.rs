use super::*;
use crate::catalog::activity::DiagnosticEvent;
use std::time::Instant;

const MAX_PENDING: usize = 256;
const MAX_PER_PLUGIN: usize = 64;

#[derive(Default)]
pub(super) struct Diagnostics {
    events: Vec<(String, DiagnosticEvent)>,
    pub(super) retry_at: Option<Instant>,
}

impl Diagnostics {
    pub(super) fn host(&mut self, id: &str, category: &'static str) {
        if self.remaining(id) > 0 {
            self.events
                .push((id.to_owned(), DiagnosticEvent::Host(category)));
        }
    }

    fn remaining(&self, id: &str) -> usize {
        let count = self
            .events
            .iter()
            .filter(|(plugin, _)| plugin == id)
            .count();
        (MAX_PENDING - self.events.len()).min(MAX_PER_PLUGIN - count)
    }

    pub(super) fn collect(&mut self, id: &str, session: &Session, limit: usize) {
        let exit = session.take_process_exit();
        let limit = if exit.is_some() { usize::MAX } else { limit };
        let room = self.remaining(id).min(limit);
        self.events
            .extend(
                session
                    .take_diagnostics(room)
                    .into_iter()
                    .map(|(level, code, execution)| {
                        (
                            id.to_owned(),
                            DiagnosticEvent::Plugin {
                                level,
                                code,
                                execution,
                            },
                        )
                    }),
            );
        if let Some(exit) = exit {
            self.process_exit(id, exit);
        }
    }

    pub(super) fn collect_process_exit(&mut self, id: &str, session: &Session) {
        if let Some(exit) = session.take_process_exit() {
            self.process_exit(id, exit);
        }
    }

    fn process_exit(&mut self, id: &str, exit: crate::session::ProcessExitDiagnostic) {
        if self.remaining(id) == 0 {
            // Keep a final OS exit even when a noisy plugin filled its pending quota.
            let oldest = self
                .events
                .iter()
                .enumerate()
                .min_by_key(|(_, (plugin, event))| {
                    (
                        plugin.as_str() != id,
                        matches!(event, DiagnosticEvent::ProcessExit(_)),
                    )
                })
                .map(|(index, _)| index)
                .expect("a full diagnostic queue contains events");
            self.events.remove(oldest);
        }
        self.events
            .push((id.to_owned(), DiagnosticEvent::ProcessExit(exit)));
    }

    pub(super) fn discard(&mut self, id: &str) {
        self.events.retain(|(plugin, _)| plugin != id);
        if self.events.is_empty() {
            self.retry_at = None;
        }
    }

    pub(super) fn flush(
        &mut self,
        catalog: &Catalog,
        now: Instant,
    ) -> crate::catalog::CatalogResult<bool> {
        if self.events.is_empty() || self.retry_at.is_some_and(|at| at > now) {
            return Ok(false);
        }
        match catalog.write_diagnostics(&self.events) {
            Err(error) if crate::catalog::storage_busy(error.as_ref()) => {
                self.retry_at = Some(now + Duration::from_secs(1));
                Ok(false)
            }
            result => {
                self.events.clear();
                self.retry_at = None;
                result.map(|()| true)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_diagnostics_retry_once_and_history_clear_discards_pending() {
        let root = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(root.path()).unwrap();
        let db = catalog.connection().unwrap();
        let id = "org.lesportal.example";
        let manifest = include_bytes!("../../../../examples/process-plugin/package/manifest.json");
        db.execute("INSERT INTO installations(plugin_id,manifest,content_hash,source,enabled) VALUES(?1,?2,'fixture','local',1)",
            rusqlite::params![id, manifest.as_slice()]).unwrap();
        let mut library = Library::default();
        library.diagnostics.host(id, "PLUGIN_READY");
        library.diagnostics.events.push((
            id.into(),
            DiagnosticEvent::Plugin {
                level: "info".into(),
                code: "FIXTURE".into(),
                execution: None,
            },
        ));
        library.diagnostics.events.push((
            id.into(),
            DiagnosticEvent::Plugin {
                level: "info".into(),
                code: "CLEARED_EXECUTION".into(),
                execution: Some("gone".into()),
            },
        ));
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        let now = Instant::now();
        assert!(!library.diagnostics.flush(&catalog, now).unwrap());
        assert!(now.elapsed() < Duration::from_secs(2));
        assert_eq!(library.diagnostics.events.len(), 3);
        db.execute_batch("ROLLBACK").unwrap();
        assert!(!library.diagnostics.flush(&catalog, now).unwrap());
        let retry = now + Duration::from_secs(1);
        assert!(library.diagnostics.flush(&catalog, retry).unwrap());
        assert!(!library.diagnostics.flush(&catalog, retry).unwrap());
        let events = Catalog::events(&db, Some(id)).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(
            (&*events[0].origin, &*events[0].code),
            ("plugin", "FIXTURE")
        );
        assert_eq!(
            (&*events[1].origin, &*events[1].code),
            ("host", "PLUGIN_READY")
        );

        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        for _ in 0..80 {
            library.diagnostics.host(id, "RISK_DENIED");
        }
        assert_eq!(library.diagnostics.events.len(), MAX_PER_PLUGIN);
        library.diagnostics.process_exit(
            id,
            crate::session::ProcessExitDiagnostic {
                category: "PLUGIN_EXIT_ERROR_0xC0000409".into(),
                level: "error",
            },
        );
        assert_eq!(library.diagnostics.events.len(), MAX_PER_PLUGIN);
        assert!(!library.diagnostics.flush(&catalog, retry).unwrap());
        db.execute_batch("ROLLBACK").unwrap();
        let retry = retry + Duration::from_secs(1);
        assert!(library.diagnostics.flush(&catalog, retry).unwrap());
        let events = Catalog::events(&db, Some(id)).unwrap();
        assert_eq!(
            (
                events[0].origin.as_str(),
                events[0].level.as_str(),
                events[0].code.as_str(),
            ),
            ("host", "error", "PLUGIN_EXIT_ERROR_0xC0000409")
        );
        library.diagnostics.host(id, "PLUGIN_READY");
        library.state.writable = true;
        library.state.packages = catalog.list().unwrap();
        library.state.activity.filter = Some(id.into());
        let target = library.state.history_clear_target().unwrap();
        library
            .apply(Command::Activity(ActivityCommand::Clear(target)), &catalog)
            .unwrap();
        assert!(library.diagnostics.events.is_empty());
        assert!(
            !library
                .diagnostics
                .flush(&catalog, retry + Duration::from_secs(1))
                .unwrap()
        );
        assert!(Catalog::events(&db, Some(id)).unwrap().is_empty());
    }
}
