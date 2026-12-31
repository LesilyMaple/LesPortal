use super::{Store, imports::ImportDisposition};
use crate::{
    exchange::{Attachment, Candidate},
    model::{Interpreter, Script, Source},
    runner::AssetLeases,
    ui::Entry,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use uuid::Uuid;

fn import_file(
    store: &mut Store,
    source: &str,
    original: &Path,
    bytes: &[u8],
    disposition: ImportDisposition,
) -> io::Result<Entry> {
    let filename = original.file_name().unwrap().to_str().unwrap();
    let plan = store.plan_import(vec![Candidate {
        source_id: Some(source.to_owned()),
        icon: None,
        shell_unset: false,
        script: Script {
            name: filename.into(),
            source: Source::File,
            interpreter: Interpreter::Cmd,
            path: original.to_str().unwrap().into(),
            ..Script::default()
        },
        attachment: Some(Attachment {
            filename: filename.into(),
            bytes: bytes.to_vec(),
        }),
    }])?;
    let mut decision = plan.rows[0].default_decision();
    decision.disposition = disposition;
    let id = store.apply_import(&plan, vec![decision])?.selected.unwrap();
    Ok(store.entries().into_iter().find(|e| e.id == id).unwrap())
}

#[test]
fn leased_revision_survives_update_while_unrelated_deleted_revision_is_collected() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let standard = temp.path().join("standard");
    fs::create_dir(&standard)?;
    let mut store = Store::open(standard.clone())?;
    let source = Uuid::new_v4().to_string();
    let original = temp.path().join("first.cmd");
    let old = import_file(
        &mut store,
        &source,
        &original,
        b"@rem first version\r\n",
        ImportDisposition::Add,
    )?;
    let old_path = PathBuf::from(&old.script.path);
    let lease_paths = store.execution_assets(&old.id);
    assert_eq!(lease_paths, vec![old_path.clone()]);
    let lease = AssetLeases::acquire(&lease_paths)?;

    let updated = import_file(
        &mut store,
        &source,
        &original,
        b"@rem replacement\r\n",
        ImportDisposition::Update,
    )?;
    assert_eq!(updated.id, old.id);
    assert_eq!(updated.revision, old.revision + 1);
    assert_ne!(updated.script.path, old.script.path);
    let unrelated = import_file(
        &mut store,
        &Uuid::new_v4().to_string(),
        &temp.path().join("second.cmd"),
        b"@rem unrelated\r\n",
        ImportDisposition::Add,
    )?;
    store.delete(&unrelated.id, unrelated.revision)?;

    drop(store);
    let mut reopened = Store::open(standard)?;
    let idle = AtomicBool::new(false);
    assert!(reopened.collect_retired(None, &idle)?);
    assert_eq!(fs::read(&old_path)?.as_slice(), b"@rem first version\r\n");
    assert!(!Path::new(&unrelated.script.path).try_exists()?);
    drop(lease);
    assert!(!reopened.collect_retired(None, &idle)?);
    assert!(!old_path.try_exists()?);
    assert_eq!(
        fs::read(&updated.script.path)?.as_slice(),
        b"@rem replacement\r\n"
    );
    assert!(!reopened.has_retired());
    Ok(())
}

#[test]
fn referenced_modified_external_and_unregistered_files_are_preserved() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let standard = temp.path().join("standard");
    fs::create_dir(&standard)?;
    let mut store = Store::open(standard.clone())?;
    let original = temp.path().join("original.cmd");
    let original_bytes = b"@rem original source\r\n";
    fs::write(&original, original_bytes)?;
    let imported = import_file(
        &mut store,
        &Uuid::new_v4().to_string(),
        &original,
        original_bytes,
        ImportDisposition::Add,
    )?;
    let imported_path = PathBuf::from(&imported.script.path);
    let slot = imported_path.parent().unwrap();
    let extra = slot.join("personal-notes.txt");
    fs::write(&extra, b"notes in the managed directory")?;

    // This ordinary action uses no import-origin record. It resolves its filename against
    // a working directory that happens to be another action's managed revision directory.
    let (alias, revision) = store.save_configured(
        None,
        0,
        Script {
            name: "Relative file reference".into(),
            source: Source::File,
            path: "original.cmd".into(),
            working_directory: slot.to_str().unwrap().into(),
            interpreter: Interpreter::Cmd,
            ..Script::default()
        },
        false,
        None,
        None,
        None,
    )?;
    let edited = import_file(
        &mut store,
        &Uuid::new_v4().to_string(),
        &temp.path().join("edited.cmd"),
        b"@rem imported\r\n",
        ImportDisposition::Add,
    )?;
    fs::write(&edited.script.path, b"changed by the user")?;
    let unregistered = standard
        .join("managed-scripts")
        .join("asset-ZZZZZZZZZZZZZZZZZZ");
    fs::create_dir(&unregistered)?;
    let unknown = unregistered.join("unknown.cmd");
    fs::write(&unknown, b"unregistered file")?;
    store.delete(&imported.id, imported.revision)?;
    store.delete(&edited.id, edited.revision)?;
    assert_eq!(store.execution_assets(&alias), vec![imported_path.clone()]);

    let idle = AtomicBool::new(false);
    assert!(!store.collect_retired(None, &idle)?);
    assert_eq!(fs::read(&imported_path)?.as_slice(), original_bytes);
    store.delete(&alias, revision)?;
    assert!(!store.collect_retired(None, &idle)?);
    assert!(!imported_path.try_exists()?);
    assert_eq!(fs::read(&original)?.as_slice(), original_bytes);
    assert_eq!(
        fs::read(extra)?.as_slice(),
        b"notes in the managed directory"
    );
    assert_eq!(
        fs::read(&edited.script.path)?.as_slice(),
        b"changed by the user"
    );
    assert_eq!(fs::read(unknown)?.as_slice(), b"unregistered file");
    Ok(())
}
