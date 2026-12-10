use super::{Library, ManagedFile};
use crate::model::{Profile, Script, Source};
use std::{
    collections::{HashMap, HashSet},
    env,
    ffi::OsStr,
    fs,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW};

pub(super) struct References {
    files: HashMap<String, ManagedFile>,
}

impl References {
    pub(super) fn new(library: &Library) -> Self {
        Self {
            files: library
                .retired
                .values()
                .chain(library.origins.values().filter_map(|o| o.managed.as_ref()))
                .map(|f| (f.slot.to_ascii_lowercase(), f.clone()))
                .collect(),
        }
    }

    fn resolver(&self) -> Resolver<'_> {
        Resolver {
            files: &self.files,
            resolved: HashMap::new(),
            home: env::var_os("USERPROFILE").map(PathBuf::from),
        }
    }

    pub(super) fn for_execution(
        &self,
        dir: &Path,
        script: &Script,
        managed: Option<&ManagedFile>,
    ) -> Vec<PathBuf> {
        if self.files.is_empty() {
            return Vec::new();
        }
        self.resolver()
            .script(script, managed, dir)
            .into_iter()
            .map(|id| self.files[&id].path(dir))
            .collect()
    }

    pub(super) fn protected(&self, dir: &Path, library: &Library) -> HashSet<String> {
        let mut protected = HashSet::new();
        let mut resolver = self.resolver();
        for entry in &library.scripts {
            let managed = library
                .origins
                .get(&entry.id)
                .and_then(|o| o.managed.as_ref());
            protected.extend(resolver.script(&entry.script, managed, dir));
        }
        for profile in &library.profiles {
            resolver.profile(profile, None, &mut protected);
        }
        protected
    }
}

struct Resolver<'a> {
    files: &'a HashMap<String, ManagedFile>,
    resolved: HashMap<PathBuf, Option<PathBuf>>,
    home: Option<PathBuf>,
}

impl Resolver<'_> {
    // All slot names are ASCII. Scan verbatim literals too, including quoted arguments,
    // embedded PowerShell/CMD paths, WSL mount paths and explicit references in inline code.
    fn text(&self, value: &str, refs: &mut HashSet<String>) {
        let lower = value.to_ascii_lowercase();
        for (i, _) in lower.match_indices("asset-") {
            if let Some(id) = lower.get(i..i + 24)
                && self.files.contains_key(id)
            {
                refs.insert(id.to_owned());
            }
        }
        for (i, _) in lower.match_indices("managed-scripts") {
            let tail = &lower[i + "managed-scripts".len()..];
            // A similarly named directory such as "managed-scripts-backup" is a separate path.
            let name_char = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
            if lower[..i].chars().next_back().is_some_and(name_char)
                || tail.chars().next().is_some_and(name_char)
            {
                continue;
            }
            let next = tail.trim_start_matches(['\\', '/']);
            if !next.starts_with("asset-")
                || !next
                    .get(..24)
                    .is_some_and(|v| v[6..].bytes().all(|b| b.is_ascii_alphanumeric()))
            {
                // The action addresses the shared directory, e.g. as cwd or via a glob.
                refs.extend(self.files.keys().cloned());
                break;
            }
        }
    }

    fn path(&mut self, path: &Path, refs: &mut HashSet<String>) {
        self.text(&path.to_string_lossy(), refs);
        if let Some(Component::Prefix(prefix)) = path.components().next()
            && matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
        {
            // A remote alias cannot be resolved without contacting its server. A matching name
            // may be a data-directory share. Unknown working folders are handled by script().
            if let Some(name) = path.file_name() {
                refs.extend(
                    self.files
                        .iter()
                        .filter(|(_, f)| name.eq_ignore_ascii_case(&f.filename))
                        .map(|(slot, _)| slot.clone()),
                );
            }
            return;
        }
        if path.as_os_str().len() > 32767 {
            return;
        }
        let resolved = self
            .resolved
            .entry(path.to_owned())
            .or_insert_with(|| local_canonical(path, 0))
            .clone();
        if let Some(full) = resolved {
            self.text(&full.to_string_lossy(), refs);
        }
    }

    fn parameter(&mut self, arg: &str, cwd: Option<&Path>, refs: &mut HashSet<String>) {
        self.text(arg, refs);
        let value = arg
            .split_once('=')
            .filter(|_| arg.starts_with(['-', '/']))
            .map_or(arg, |(_, v)| v)
            .trim_matches(['"', '\'']);
        if let Some(cwd) = cwd
            && !value.is_empty()
            && !value.contains(['\n', '\r', '\0'])
        {
            self.path(&cwd.join(value), refs);
        }
    }

    fn profile(&mut self, p: &Profile, cwd: Option<&Path>, refs: &mut HashSet<String>) {
        self.path(Path::new(p.executable.trim()), refs);
        for arg in &p.arguments {
            self.parameter(arg, cwd, refs);
        }
    }

    fn script(&mut self, s: &Script, managed: Option<&ManagedFile>, dir: &Path) -> HashSet<String> {
        let mut refs = HashSet::new();
        if s.source == Source::Shortcut {
            return refs;
        }
        let supplied = s.working_directory.trim();
        let mut cwd = self
            .home
            .as_deref()
            .unwrap_or_else(|| Path::new(""))
            .join(supplied);
        if !supplied.is_empty() {
            self.path(&cwd, &mut refs);
            if let Some(Component::Prefix(prefix)) = cwd.components().next()
                && matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
            {
                refs.extend(self.files.keys().cloned());
            }
        }
        if s.source != Source::Inline {
            let target = managed
                .map(|f| f.path(dir))
                .unwrap_or_else(|| cwd.join(s.path.trim()));
            self.path(&target, &mut refs);
            if s.source == Source::Program && Path::new(s.path.trim()).components().count() == 1 {
                let name = Path::new(s.path.trim());
                let name = if name.extension().is_none() {
                    name.with_extension("exe")
                } else {
                    name.to_owned()
                };
                if self
                    .files
                    .values()
                    .any(|f| name.as_os_str().eq_ignore_ascii_case(&f.filename))
                {
                    for p in env::split_paths(&env::var_os("PATH").unwrap_or_default())
                        .filter(|p| p.is_absolute())
                    {
                        self.path(&p.join(&name), &mut refs);
                    }
                }
            }
            if supplied.is_empty()
                && let Some(parent) = target.parent()
            {
                cwd = parent.to_owned();
            }
        }
        self.text(&s.body, &mut refs);
        if let Some(exe) = &s.interpreter_path {
            self.path(Path::new(exe), &mut refs);
        }
        for arg in &s.arguments {
            self.parameter(arg, Some(&cwd), &mut refs);
        }
        if let Some(p) = &s.profile {
            self.profile(p, Some(&cwd), &mut refs);
        }
        refs
    }
}

// Resolve local junctions and short names for structured fields. Do not trigger network
// authentication, follow device namespaces or hydrate arbitrary reparse providers.
fn local_canonical(path: &Path, depth: usize) -> Option<PathBuf> {
    if depth > 8 || !path.is_absolute() {
        return None;
    }
    let mut components = path.components();
    let Component::Prefix(prefix) = components.next()? else {
        return None;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return None;
    };
    let root = format!("{}:\\", letter as char);
    let wide: Vec<_> = OsStr::new(&root).encode_wide().chain([0]).collect();
    if !matches!(unsafe { GetDriveTypeW(wide.as_ptr()) }, 2 | 3 | 5 | 6) {
        return None;
    }
    let mut current = PathBuf::from(root);
    while let Some(component) = components.next() {
        match component {
            Component::RootDir | Component::CurDir => continue,
            Component::ParentDir => {
                current.pop();
                continue;
            }
            Component::Normal(name) => {
                crate::exchange::check_filename(name.to_str()?).ok()?;
                current.push(name);
            }
            Component::Prefix(_) => return None,
        }
        let meta = fs::symlink_metadata(&current).ok()?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            let target = fs::read_link(&current).ok()?;
            let absolute = current.parent()?.join(target);
            return local_canonical(&absolute.join(components.as_path()), depth + 1);
        }
    }
    fs::canonicalize(current).ok()
}
