use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};

use lesportal_protocol::{
    Manifest,
    package::{MAX_EXECUTABLE_BYTES, PackageFile, entry_path, package_path, validate_pe},
};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::{CatalogResult, RuntimePackage};

mod retirement;
pub(super) use retirement::{discard_upgraded_program, dispose, open_for_discard};

const MANIFEST_LIMIT: usize = 256 * 1024;
const REPARSE_POINT: u32 = 0x400;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const SHARE_READ: u32 = 1;
const SHARE_WRITE: u32 = 2;

pub(super) fn lock_library(path: &Path) -> CatalogResult<File> {
    // Ownership follows the handle, so a lock file left by a stopped Host is reusable.
    let handle = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(32 | 33) => "此数据目录正在由另一个 Host 使用".to_owned(),
            _ => format!("无法锁定数据目录 {}：{error}", path.display()),
        })?;
    let metadata = handle.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & REPARSE_POINT != 0 {
        return Err("数据目录锁不是普通文件".into());
    }
    Ok(handle)
}

pub(super) fn directory_handle(path: &Path) -> CatalogResult<File> {
    let handle = OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ | SHARE_WRITE)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = handle.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & REPARSE_POINT != 0 {
        return Err(format!("目录必须是普通目录：{}", path.display()).into());
    }
    Ok(handle)
}

pub(super) fn ensure_directory(path: &Path) -> CatalogResult<File> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    directory_handle(path)
}

pub(super) fn file_handle(path: &Path) -> CatalogResult<File> {
    // Read the exact handle we validated; deny modification and replacement until drop.
    let handle = OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
    let metadata = handle.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & REPARSE_POINT != 0 {
        return Err(format!("包文件不能是目录或重解析点：{}", path.display()).into());
    }
    Ok(handle)
}

pub(super) fn local_directory(path: &Path) -> CatalogResult<PathBuf> {
    let directory = path.canonicalize()?;
    match directory.components().next() {
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) =>
        {
            Ok(directory)
        }
        _ => Err("请选择本地盘符下的目录".into()),
    }
}

fn package_paths(manifest: &Manifest) -> CatalogResult<Vec<PathBuf>> {
    let mut files = vec![
        PathBuf::from("manifest.json"),
        entry_path(&manifest.entrypoint)?,
    ];
    for file in &manifest.package_files {
        files.push(package_path(&file.path)?);
    }
    Ok(files)
}

fn package_layout(manifest: &Manifest) -> CatalogResult<BTreeMap<PathBuf, BTreeSet<OsString>>> {
    let mut layout = BTreeMap::<PathBuf, BTreeSet<OsString>>::new();
    for file in package_paths(manifest)? {
        let mut parent = PathBuf::new();
        for component in file.components() {
            let name = component.as_os_str();
            layout
                .entry(parent.clone())
                .or_default()
                .insert(name.into());
            parent.push(name);
        }
    }
    Ok(layout)
}

// Keep every parent pinned while verifying names or opening files. A replaced
// directory must never redirect the importer or a running plugin's resources.
fn pin_layout(directory: &Path, manifest: &Manifest) -> CatalogResult<Vec<File>> {
    let mut guards = Vec::new();
    for (parent, expected) in package_layout(manifest)? {
        let path = directory.join(parent);
        guards.push(directory_handle(&path)?);
        let actual = fs::read_dir(&path)?
            .map(|child| child.map(|item| item.file_name()))
            .collect::<io::Result<BTreeSet<_>>>()?;
        if actual != expected {
            return Err(format!("包目录的文件或目录与清单声明不符：{}", path.display()).into());
        }
    }
    Ok(guards)
}

fn read_manifest(file: &File) -> CatalogResult<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MANIFEST_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MANIFEST_LIMIT {
        return Err("manifest.json 超过 256 KiB".into());
    }
    Ok(bytes)
}

// The manifest's length separates its bytes from the executable in the package hash.
fn package_hash(manifest: &[u8], executable: &mut File) -> CatalogResult<String> {
    let size = executable.metadata()?.len();
    if size == 0 || size > MAX_EXECUTABLE_BYTES {
        return Err("entrypoint 文件必须非空且不超过 128 MiB".into());
    }
    let mut digest = Sha256::new();
    digest.update((manifest.len() as u64).to_le_bytes());
    digest.update(manifest);
    let mut buffer = [0u8; 32 * 1024];
    let mut count = 0u64;
    loop {
        let len = executable.read(&mut buffer)?;
        if len == 0 {
            break;
        }
        count += len as u64;
        if count > size {
            return Err("读取期间 entrypoint 文件大小发生变化".into());
        }
        digest.update(&buffer[..len]);
    }
    if count != size {
        return Err("读取期间 entrypoint 文件长度不符".into());
    }
    Ok(format!("{:x}", digest.finalize()))
}

pub(crate) struct StagedPackage {
    pub(crate) manifest: Manifest,
    pub(super) bytes: Vec<u8>,
    pub(crate) hash: String,
    pub(super) source: String,
    pub(super) dir: TempDir,
}

enum PackageSource {
    Directory(PathBuf),
    Zip(super::archive::PackageZip),
}

impl PackageSource {
    fn copy(&mut self, file: &Path, limit: u64, destination: &mut File) -> CatalogResult<()> {
        match self {
            Self::Zip(zip) => zip.package_file(file, limit, destination),
            Self::Directory(root) => {
                let input = file_handle(&root.join(file))?;
                if input.metadata()?.len() > limit
                    || io::copy(&mut input.take(limit + 1), destination)? > limit
                {
                    return Err(format!("包文件超过大小限制：{}", file.display()).into());
                }
                Ok(())
            }
        }
    }
}

fn staged_file(dir: &Path, relative: &Path) -> CatalogResult<File> {
    let path = dir.join(relative);
    fs::create_dir_all(path.parent().ok_or("包文件缺少上级目录")?)?;
    Ok(File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .open(path)?)
}

pub(super) fn stage(source: &Path, packages: &Path, data: &Path) -> CatalogResult<StagedPackage> {
    use crate::platform_log::import_step;
    import_step("staging");
    // Check the original path before canonicalization, which would follow a reparse point.
    let (mut input, bytes, manifest, origin, _guards) = if fs::symlink_metadata(source)?.is_file() {
        let mut zip = super::archive::PackageZip::open(source)?;
        import_step("zip_open");
        let origin = local_directory(source)?;
        let (bytes, manifest) = zip.manifest()?;
        zip.check_files(&manifest)?;
        (PackageSource::Zip(zip), bytes, manifest, origin, Vec::new())
    } else {
        let guard = directory_handle(source)?;
        let origin = local_directory(source)?;
        let bytes = read_manifest(&file_handle(&origin.join("manifest.json"))?)?;
        let manifest = Manifest::parse(&bytes)?;
        for relative in package_paths(&manifest)? {
            let path = origin.join(relative);
            if inside(&path, packages) || inside(&path, data) {
                return Err("导入源的文件不能位于平台受管目录".into());
            }
        }
        let mut guards = pin_layout(&origin, &manifest)?;
        guards.push(guard);
        (
            PackageSource::Directory(origin.clone()),
            bytes,
            manifest,
            origin,
            guards,
        )
    };
    if let Some(reason) = super::retired_plugin(&manifest.plugin_id) {
        return Err(reason.into());
    }
    if manifest.plugin_id == super::ai::AI_SERVICE {
        return Err("该插件 ID 已由平台 AI 服务保留。".into());
    }
    if inside(&origin, packages) || inside(&origin, data) {
        return Err("请选择平台受管目录之外的原始插件包".into());
    }
    let dir = tempfile::Builder::new()
        .prefix(".import-")
        .tempdir_in(packages)?;
    import_step("staging_directory_created");
    let mut saved_manifest = File::create_new(dir.path().join("manifest.json"))?;
    saved_manifest.write_all(&bytes)?;
    saved_manifest.sync_all()?;
    import_step("manifest_synced");
    let entry = entry_path(&manifest.entrypoint)?;
    let mut exe = staged_file(dir.path(), &entry)?;
    import_step("exe_created");
    input.copy(&entry, MAX_EXECUTABLE_BYTES, &mut exe)?;
    import_step("exe_written");
    exe.sync_all()?;
    import_step("exe_synced");
    exe.rewind()?;
    validate_pe(&mut exe)?;
    // The original identity format remains valid. Its manifest bytes commit to
    // the size, path and SHA-256 of every resource, verified on import and launch.
    let hash = package_hash(&bytes, &mut exe)?;
    import_step("exe_verified");
    for resource in &manifest.package_files {
        let path = package_path(&resource.path)?;
        let mut stored = staged_file(dir.path(), &path)?;
        input.copy(&path, resource.size, &mut stored)?;
        stored.sync_all()?;
        stored.rewind()?;
        resource.verify_copy(stored, io::sink())?;
    }
    import_step("resources_verified");
    Ok(StagedPackage {
        manifest,
        bytes,
        hash,
        source: origin.display().to_string(),
        dir,
    })
}

pub(super) fn inspect_plugin(source: &Path) -> CatalogResult<(String, String)> {
    crate::platform_log::import_step("inspect_source");
    if fs::symlink_metadata(source)?.is_file() {
        crate::platform_log::import_step("source_metadata");
        let mut zip = super::archive::PackageZip::open(source)?;
        crate::platform_log::import_step("source_open");
        let (_, m) = zip.manifest()?;
        drop(zip);
        return Ok((m.plugin_id, m.version));
    }
    let _directory = directory_handle(source)?;
    let bytes = read_manifest(&file_handle(&source.join("manifest.json"))?)?;
    let manifest = Manifest::parse(&bytes)?;
    Ok((manifest.plugin_id, manifest.version))
}

pub(super) struct EntryCheck {
    manifest_bytes: Vec<u8>,
    expected_hash: String,
    file: File,
    resources: Vec<(PackageFile, File)>,
}

impl EntryCheck {
    fn verify(&mut self) -> CatalogResult<()> {
        self.file.rewind()?;
        if package_hash(&self.manifest_bytes, &mut self.file)? != self.expected_hash {
            return Err("受管包入口文件的 SHA-256 已改变，拒绝启动".into());
        }
        for (declared, file) in &mut self.resources {
            file.rewind()?;
            declared.verify_copy(file, io::sink())?;
        }
        Ok(())
    }

    fn into_guards(self, guards: &mut Vec<File>) {
        guards.push(self.file);
        guards.extend(self.resources.into_iter().map(|(_, file)| file));
    }
}

struct PinnedProgram {
    executable: PathBuf,
    manifest: Manifest,
    guards: Vec<File>,
    check: EntryCheck,
}

fn pin_program(
    packages: &Path,
    expected_manifest: &[u8],
    expected_hash: &str,
) -> CatalogResult<PinnedProgram> {
    let directory = package_directory(packages, expected_hash)?;
    let mut guards = vec![directory_handle(packages)?, directory_handle(&directory)?];
    let manifest_file = file_handle(&directory.join("manifest.json"))?;
    let bytes = read_manifest(&manifest_file)?;
    if bytes != expected_manifest {
        return Err("受管包 manifest.json 已改变，拒绝启动".into());
    }
    let manifest = Manifest::parse(&bytes)?;
    let entry = entry_path(&manifest.entrypoint)?;
    guards.extend(pin_layout(&directory, &manifest)?);
    let mut resources = Vec::new();
    for resource in &manifest.package_files {
        let path = directory.join(package_path(&resource.path)?);
        resources.push((resource.clone(), file_handle(&path)?));
    }
    let executable = directory.join(&entry);
    let file = file_handle(&executable)?;
    guards.push(manifest_file);
    Ok(PinnedProgram {
        executable,
        manifest,
        guards,
        check: EntryCheck {
            manifest_bytes: bytes,
            expected_hash: expected_hash.to_owned(),
            file,
            resources,
        },
    })
}

pub(super) fn verified_program(
    packages: &Path,
    expected_manifest: &[u8],
    expected_hash: &str,
) -> CatalogResult<(PathBuf, Manifest, Vec<File>)> {
    let mut program = pin_program(packages, expected_manifest, expected_hash)?;
    program.check.verify()?;
    program.check.into_guards(&mut program.guards);
    Ok((program.executable, program.manifest, program.guards))
}

impl RuntimePackage {
    pub(crate) fn verify_entrypoint(&mut self) -> CatalogResult<()> {
        if let Some(check) = self.entry_check.as_mut() {
            check.verify()?;
            self.entry_check
                .take()
                .unwrap()
                .into_guards(&mut self._guards);
        }
        Ok(())
    }
}

pub(super) fn verified(
    packages: &Path,
    plugin_data: &Path,
    expected_manifest: &[u8],
    expected_hash: &str,
    generation: &str,
    create_storage: bool,
) -> CatalogResult<RuntimePackage> {
    let mut package = prepare(
        packages,
        plugin_data,
        expected_manifest,
        expected_hash,
        generation,
        create_storage,
    )?;
    package.verify_entrypoint()?;
    Ok(package)
}

pub(super) fn prepare(
    packages: &Path,
    plugin_data: &Path,
    expected_manifest: &[u8],
    expected_hash: &str,
    generation: &str,
    create_storage: bool,
) -> CatalogResult<RuntimePackage> {
    let PinnedProgram {
        executable,
        manifest,
        mut guards,
        check,
    } = pin_program(packages, expected_manifest, expected_hash)?;
    let (data, data_guards) =
        generation_directory(plugin_data, &manifest.plugin_id, generation, create_storage)?;
    guards.extend(data_guards);
    let standard_data = data.join("standard");
    // User-cleared history must not be resurrected by rolling back a generation.
    let history = manifest
        .required_features
        .iter()
        .any(|feature| feature == "storage.privateHistory")
        .then(|| data_directory(plugin_data, &manifest.plugin_id).join("history"));
    if let Some(path) = &history {
        guards.push(ensure_directory(path)?);
    }
    let cache = data.join("cache");
    guards.push(if create_storage {
        ensure_directory(&standard_data)?
    } else {
        directory_handle(&standard_data)?
    });
    guards.push(ensure_directory(&cache)?);
    let temporary = cache.join("temp");
    guards.push(ensure_directory(&temporary)?);
    Ok(RuntimePackage {
        settings_json: "{}".into(),
        sealed_settings: Default::default(),
        executable,
        manifest,
        standard_data,
        history,
        cache,
        temporary,
        entry_check: Some(check),
        _guards: guards,
    })
}

pub(super) fn generation_directory(
    root: &Path,
    id: &str,
    generation: &str,
    create: bool,
) -> CatalogResult<(PathBuf, Vec<File>)> {
    let mut path = data_directory(root, id);
    let open = if create {
        ensure_directory
    } else {
        directory_handle
    };
    let mut guards = vec![open(&path)?];
    if !generation.is_empty() {
        let uuid = uuid::Uuid::parse_str(generation)?;
        if uuid.to_string() != generation {
            return Err("数据代标识无效".into());
        }
        path.push("generations");
        guards.push(open(&path)?);
        path.push(generation);
        guards.push(open(&path)?);
    }
    Ok((path, guards))
}

pub(super) fn create_generation(
    root: &Path,
    id: &str,
    generation: &str,
) -> CatalogResult<Vec<File>> {
    if uuid::Uuid::parse_str(generation)?.to_string() != generation {
        return Err("候选数据代标识无效".into());
    }
    let (data, mut guards) = generation_directory(root, id, "", false)?;
    let generations = data.join("generations");
    guards.push(ensure_directory(&generations)?);
    let candidate = generations.join(generation);
    fs::create_dir(&candidate)?;
    guards.push(directory_handle(&candidate)?);
    for sub in ["standard", "cache"] {
        let path = candidate.join(sub);
        fs::create_dir(&path)?;
        guards.push(directory_handle(&path)?);
    }
    Ok(guards)
}

pub(super) fn package_directory(packages: &Path, hash: &str) -> CatalogResult<PathBuf> {
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("受管包记录中的 SHA-256 无效".into());
    }
    Ok(packages.join(hash))
}

// 稳定 ID 与版本/包散列无关，映射后的目录名不会成为 Windows 保留设备名。
pub(super) fn data_directory(plugin_data: &Path, id: &str) -> PathBuf {
    plugin_data.join(format!("{:x}", Sha256::digest(id.as_bytes())))
}

fn inside(path: &Path, root: &Path) -> bool {
    path.ancestors()
        .any(|parent| parent.as_os_str().eq_ignore_ascii_case(root.as_os_str()))
}

fn remove_package_file(path: &Path) -> CatalogResult<()> {
    // An exited executable can briefly retain a Windows sharing lock. The caller
    // holds its parent directory handle throughout these bounded attempts.
    let mut delays = [25, 75, 150, 300].into_iter();
    loop {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
            Ok(meta) if !meta.is_file() || meta.file_attributes() & REPARSE_POINT != 0 => {
                return Err(format!("拒绝清理非普通包文件：{}", path.display()).into());
            }
            Ok(_) => {}
        }
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                if e.raw_os_error() == Some(32)
                    && let Some(delay) = delays.next()
                {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                    continue;
                }
                return Err(format!("无法删除包文件 {}：{e}", path.display()).into());
            }
        }
    }
}

// Delete only manifest-owned names. An interrupted uninstall can be resumed
// from its database manifest even if some files or directories are already gone.
fn remove_program(directory: &Path, files: &[PathBuf]) -> CatalogResult<()> {
    let Some(guard) = existing_directory(directory)? else {
        return Ok(());
    };
    let mut children = BTreeMap::<OsString, Vec<PathBuf>>::new();
    for path in files {
        let mut parts = path.components();
        let name = parts.next().ok_or("受管文件路径为空")?.as_os_str();
        if parts.as_path().as_os_str().is_empty() {
            remove_package_file(&directory.join(name))?;
        } else {
            children
                .entry(name.into())
                .or_default()
                .push(parts.as_path().into());
        }
    }
    for (name, nested) in children {
        remove_program(&directory.join(name), &nested)?;
    }
    drop(guard);
    fs::remove_dir(directory).map_err(|e| match e.kind() {
        io::ErrorKind::DirectoryNotEmpty => {
            format!("受管程序目录含额外项目，请先移出：{}", directory.display()).into()
        }
        _ => format!("无法移除包目录 {}：{e}", directory.display()).into(),
    })
}

fn remove_owned_tree(path: &Path) -> CatalogResult<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(meta) if !meta.is_dir() || meta.file_attributes() & REPARSE_POINT != 0 => {
            return Err(format!("拒绝清理非普通目录：{}", path.display()).into());
        }
        Ok(_) => {}
    }
    // Windows 标准库按句柄遍历，删除树内链接本身；上级目录已固定。
    fs::remove_dir_all(path).map_err(|e| format!("无法清理 {}：{e}", path.display()).into())
}

pub(super) fn existing_directory(path: &Path) -> CatalogResult<Option<File>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(_) => Ok(Some(directory_handle(path)?)),
    }
}

fn protect_sources(scope: &Path, originals: &[PathBuf]) -> CatalogResult<()> {
    for original in originals {
        if inside(original, scope) && original.try_exists()? {
            return Err(format!("清理范围含原始插件包，请先移出 {}", original.display()).into());
        }
    }
    Ok(())
}

fn remove_empty_directory(path: &Path) -> CatalogResult<()> {
    let Some(guard) = existing_directory(path)? else {
        return Ok(());
    };
    drop(guard);
    match fs::remove_dir(path) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound
            ) =>
        {
            Ok(())
        }
        result => Ok(result?),
    }
}

pub(super) fn discard_private_data(
    plugin_data: &Path,
    id: &str,
    generation: &str,
) -> CatalogResult<()> {
    if uuid::Uuid::parse_str(generation)?.to_string() != generation {
        return Err("无效的私有数据代".into());
    }
    let data = data_directory(plugin_data, id);
    let Some(_data) = existing_directory(&data)? else {
        return Ok(());
    };
    let generations = data.join("generations");
    let Some(_generations) = existing_directory(&generations)? else {
        return Ok(());
    };
    let private = generations.join(generation);
    let Some(guard) = existing_directory(&private)? else {
        return Ok(());
    };
    remove_owned_tree(&private.join("cache"))?;
    remove_owned_tree(&private.join("standard"))?;
    drop(guard);
    remove_empty_directory(&private)
}

pub(super) fn discard_private_program(
    packages: &Path,
    hash: &str,
    manifest: &Manifest,
    originals: &[PathBuf],
) -> CatalogResult<()> {
    let dir = package_directory(packages, hash)?;
    protect_sources(&dir, originals)?;
    remove_program(&dir, &package_paths(manifest)?)
}

pub(super) fn uninstall(
    packages: &Path,
    plugin_data: &Path,
    id: &str,
    versions: &[(super::upgrade::OwnedVersion, bool)],
    delete_data: bool,
) -> CatalogResult<()> {
    use std::collections::BTreeMap;
    let data = data_directory(plugin_data, id);
    let mut programs = BTreeMap::new();
    let mut generations = BTreeMap::new();
    let mut originals = Vec::new();
    let mut owns_history = false;
    for (v, keep) in versions {
        let manifest = Manifest::parse(&v.manifest)?;
        owns_history |= v.owns_data
            && manifest
                .required_features
                .iter()
                .any(|feature| feature == "storage.privateHistory");
        let files = package_paths(&manifest)?;
        let source = PathBuf::from(&v.source);
        originals.extend(files.iter().map(|file| source.join(file)));
        originals.push(source);
        if v.owns_program || verified_program(packages, &v.manifest, &v.hash).is_ok() {
            programs.insert(package_directory(packages, &v.hash)?, files);
        }
        if !v.owns_data {
            continue;
        }
        if !v.generation.is_empty()
            && uuid::Uuid::parse_str(&v.generation)?.to_string() != v.generation
        {
            return Err("卸载记录中的数据代标识无效".into());
        }
        *generations.entry(&v.generation).or_insert(false) |= *keep;
    }

    // Validate every touched ancestor and original source before removing any files.
    let mut cache = Vec::new();
    let mut standards = Vec::new();
    let mut empty_generations = Vec::new();
    let mut parents = Vec::new();
    if let Some(root) = existing_directory(&data)? {
        parents.push(root);
        if delete_data && owns_history {
            standards.push(data.join("history"));
        }
        for (generation, keep) in generations {
            let dir = if generation.is_empty() {
                data.clone()
            } else {
                let generations = data.join("generations");
                let Some(guard) = existing_directory(&generations)? else {
                    continue;
                };
                parents.push(guard);
                let generation = generations.join(generation);
                let Some(guard) = existing_directory(&generation)? else {
                    continue;
                };
                parents.push(guard);
                generation
            };
            cache.push(dir.join("cache"));
            if delete_data || !keep {
                standards.push(dir.join("standard"));
                if !generation.is_empty() {
                    empty_generations.push(dir);
                }
            }
        }
    }
    for scope in programs.keys().chain(&cache).chain(&standards) {
        protect_sources(scope, &originals)?;
    }
    for (program, files) in programs {
        remove_program(&program, &files)?;
    }
    for path in cache.iter().chain(&standards) {
        remove_owned_tree(path)?;
    }
    drop(parents);
    if let Some(data_guard) = existing_directory(&data)? {
        let mapped = data.join("generations");
        if !empty_generations.is_empty()
            && let Some(guard) = existing_directory(&mapped)?
        {
            for dir in empty_generations {
                remove_empty_directory(&dir)?;
            }
            drop(guard);
            remove_empty_directory(&mapped)?;
        }
        drop(data_guard);
        if delete_data {
            remove_empty_directory(&data)?;
        }
    }
    Ok(())
}
