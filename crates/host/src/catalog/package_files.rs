use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};

use lesportal_protocol::{
    Manifest,
    package::{MAX_EXECUTABLE_BYTES, entry_path, validate_pe},
};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::{CatalogResult, RuntimePackage};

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
            Some(32 | 33) => "此便携目录正在由另一个 Host 使用".to_owned(),
            _ => format!("无法锁定便携目录 {}：{error}", path.display()),
        })?;
    let metadata = handle.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & REPARSE_POINT != 0 {
        return Err("便携目录锁不是普通文件".into());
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

// M1 installs exactly two files. Reject later side-loaded DLLs or other additions.
fn verify_layout(directory: &Path, entry: &Path) -> CatalogResult<()> {
    let mut current = directory.to_path_buf();
    for (index, component) in entry.components().enumerate() {
        let expected = component.as_os_str();
        for child in fs::read_dir(&current)? {
            let name = child?.file_name();
            if name != expected && !(index == 0 && name == "manifest.json") {
                return Err(
                    format!("受管包出现额外文件或目录：{}", current.join(name).display()).into(),
                );
            }
        }
        current.push(expected);
    }
    Ok(())
}

fn pin_dirs(base: &Path, entry: &Path) -> CatalogResult<Vec<File>> {
    let mut guards = Vec::new();
    let mut parent = base.to_path_buf();
    if let Some(ancestors) = entry.parent() {
        for component in ancestors.components() {
            parent.push(component);
            guards.push(directory_handle(&parent)?);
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
fn hash_and_copy(
    manifest: &[u8],
    executable: &mut File,
    mut target: impl Write,
) -> CatalogResult<String> {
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
        target.write_all(&buffer[..len])?;
    }
    if count != size {
        return Err("读取期间 entrypoint 文件长度不符".into());
    }
    Ok(format!("{:x}", digest.finalize()))
}

pub(super) struct StagedPackage {
    pub(super) manifest: Manifest,
    pub(super) bytes: Vec<u8>,
    pub(super) hash: String,
    pub(super) source: String,
    pub(super) dir: TempDir,
}

pub(super) fn stage(source: &Path, packages: &Path, data: &Path) -> CatalogResult<StagedPackage> {
    if fs::symlink_metadata(source)?.is_file() {
        let mut zip = super::archive::PackageZip::open(source)?;
        let origin = local_directory(source)?;
        if inside(&origin, packages) || inside(&origin, data) {
            return Err("请选择便携受管目录之外的原始插件包".into());
        }
        let (bytes, manifest) = zip.manifest()?;
        let entry = entry_path(&manifest.entrypoint)?;
        let mut exe = tempfile::tempfile_in(packages)?;
        zip.executable(&manifest.entrypoint, &mut exe)?;
        exe.rewind()?;
        return stage_files(origin, packages, bytes, manifest, entry, exe);
    }
    let _root_guard = directory_handle(source)?;
    let source = local_directory(source)?;
    if inside(&source, packages) || inside(&source, data) {
        return Err("请选择便携受管目录之外的原始插件包".into());
    }
    let manifest_file = file_handle(&source.join("manifest.json"))?;
    let bytes = read_manifest(&manifest_file)?;
    let manifest = Manifest::parse(&bytes)?;
    let entry = entry_path(&manifest.entrypoint)?;
    let _parents = pin_dirs(&source, &entry)?;
    let source_exe = source.join(&entry);
    if inside(&source_exe, packages) || inside(&source_exe, data) {
        return Err("导入源的入口不能位于便携受管目录".into());
    }
    let executable = file_handle(&source_exe)?;
    stage_files(source, packages, bytes, manifest, entry, executable)
}

fn stage_files(
    source: PathBuf,
    packages: &Path,
    bytes: Vec<u8>,
    manifest: Manifest,
    entry: PathBuf,
    mut executable: File,
) -> CatalogResult<StagedPackage> {
    validate_pe(&mut executable)?;

    let dir = tempfile::Builder::new()
        .prefix(".import-")
        .tempdir_in(packages)?;
    let mut saved_manifest = File::create_new(dir.path().join("manifest.json"))?;
    saved_manifest.write_all(&bytes)?;
    saved_manifest.sync_all()?;
    let destination = dir.path().join(entry);
    fs::create_dir_all(destination.parent().ok_or("入口缺少上级目录")?)?;
    let mut saved_exe = File::create_new(destination)?;
    let hash = hash_and_copy(&bytes, &mut executable, &mut saved_exe)?;
    saved_exe.sync_all()?;
    Ok(StagedPackage {
        manifest,
        bytes,
        hash,
        source: source.display().to_string(),
        dir,
    })
}

pub(super) fn inspect_plugin(source: &Path) -> CatalogResult<(String, String)> {
    if fs::symlink_metadata(source)?.is_file() {
        let (_, m) = super::archive::PackageZip::open(source)?.manifest()?;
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
}

impl EntryCheck {
    fn verify(&mut self) -> CatalogResult<()> {
        self.file.rewind()?;
        if hash_and_copy(&self.manifest_bytes, &mut self.file, io::sink())? != self.expected_hash {
            return Err("受管包入口文件的 SHA-256 已改变，拒绝启动".into());
        }
        Ok(())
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
    guards.extend(pin_dirs(&directory, &entry)?);
    verify_layout(&directory, &entry)?;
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
    program.guards.push(program.check.file);
    Ok((program.executable, program.manifest, program.guards))
}

impl RuntimePackage {
    pub(crate) fn verify_entrypoint(&mut self) -> CatalogResult<()> {
        if let Some(check) = self.entry_check.as_mut() {
            check.verify()?;
            self._guards.push(self.entry_check.take().unwrap().file);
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
        cache,
        temporary,
        entry_check: Some(check),
        _guards: guards,
    })
}

fn generation_directory(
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

fn package_directory(packages: &Path, hash: &str) -> CatalogResult<PathBuf> {
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("受管包记录中的 SHA-256 无效".into());
    }
    Ok(packages.join(hash))
}

// 稳定 ID 与版本/包散列无关，映射后的目录名不会成为 Windows 保留设备名。
fn data_directory(plugin_data: &Path, id: &str) -> PathBuf {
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

// 沿已验证的入口相对路径逐层固定父目录，只删除 Host 导入的 EXE、清单和空目录。
// 每一步允许目标已不存在，因此部分删除后可以按同一份数据库清单重试。
fn remove_program(directory: &Path, entry: &Path, package_root: bool) -> CatalogResult<()> {
    match fs::symlink_metadata(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(_) => {}
    }
    let guard = directory_handle(directory)?;
    let mut parts = entry.components();
    let name = parts.next().ok_or("缺少受管程序入口")?;
    let child = directory.join(name);
    if parts.as_path().as_os_str().is_empty() {
        remove_package_file(&child)?;
    } else {
        remove_program(&child, parts.as_path(), false)?;
    }
    if package_root {
        remove_package_file(&directory.join("manifest.json"))?;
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

fn existing_directory(path: &Path) -> CatalogResult<Option<File>> {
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
    remove_program(&dir, &entry_path(&manifest.entrypoint)?, true)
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
    for (v, keep) in versions {
        let manifest = Manifest::parse(&v.manifest)?;
        let entry = entry_path(&manifest.entrypoint)?;
        let source = PathBuf::from(&v.source);
        originals.extend([source.join(&entry), source]);
        if v.owns_program || verified_program(packages, &v.manifest, &v.hash).is_ok() {
            programs.insert(package_directory(packages, &v.hash)?, entry);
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
    for (program, entry) in programs {
        remove_program(&program, &entry, true)?;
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
