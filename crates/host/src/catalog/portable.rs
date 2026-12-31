//! 发行工具在全新目录登记随包插件。只准备清单中明确选择的授权，不启动插件。
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use super::{Catalog, CatalogResult, package_files};

pub(crate) fn prepare_command(mut args: impl Iterator<Item = OsString>) -> Option<ExitCode> {
    let command = args.next()?;
    if command == "--cleanup-upgraded-plugins" {
        if args.next().is_some() {
            eprintln!("插件清理不接受其他目录或参数");
            return Some(ExitCode::FAILURE);
        }
        return Some(match super::debug_updates::clean_current() {
            Ok((programs, archives)) => {
                println!("已清理 {programs} 份旧插件程序和 {archives} 份已安装的插件包");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("插件清理未完成：{error}");
                ExitCode::FAILURE
            }
        });
    }
    if command != "--prepare-portable" {
        return None;
    }
    let result = match (args.next(), args.next(), args.next()) {
        (Some(selection), Some(output), None) => prepare(Path::new(&selection), Path::new(&output)),
        _ => Err("用法：lesportal-host.exe --prepare-portable <预装清单> <新目录>".into()),
    };
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("生成便携安装目录失败：{error}");
            ExitCode::FAILURE
        }
    })
}

fn prepare(selection: &Path, output: &Path) -> CatalogResult<()> {
    // The packager resolves the user's list and writes this private work order.
    let selected: Vec<(PathBuf, bool)> = serde_json::from_reader(fs::File::open(selection)?)?;
    // An existing portable tree, even an apparently empty one, is never a packaging input.
    fs::create_dir(output)?;
    if selected.is_empty() {
        return Ok(());
    }
    let work = tempfile::Builder::new()
        .prefix(".portable-catalog-")
        .tempdir_in(output.parent().ok_or("便携输出缺少上级目录")?)?;
    let catalog = Catalog::open_inner(work.path(), false)?;
    let data = catalog.plugin_data.parent().ok_or("缺少数据根")?;
    let mut seen = BTreeSet::new();
    let mut programs = Vec::new();
    for (source, enabled) in selected {
        if !fs::symlink_metadata(&source)?.is_file() {
            return Err(format!("清单所选的插件不是 ZIP 文件：{}", source.display()).into());
        }
        let mut staged = package_files::stage(&source, &catalog.packages, data)
            .map_err(|e| format!("校验 {} 失败：{e}", source.display()))?;
        let id = staged.manifest.plugin_id.clone();
        if !seen.insert(id.clone()) {
            return Err(format!("预装清单重复选择了 pluginId {id}").into());
        }
        // No publisher path may reach SQLite, including its free pages or a journal.
        staged.source = format!("预装/{id}");
        programs.push(catalog.install_staged(staged)?.content_hash);
        if enabled {
            catalog.set_enabled_inner(&id, true)?;
        }
    }
    let database = catalog.database.clone();
    let packages = catalog.packages.clone();
    // Catalog holds Windows directory/lock handles for its lifetime. Only the closed
    // database and the verified programs are moved into the distribution tree.
    drop(catalog);
    let platform = output.join("data/platform");
    fs::create_dir_all(&platform)?;
    fs::rename(database, platform.join("platform.sqlite"))?;
    // Upgrade snapshots need the original standard directory even for a cold
    // or disabled installation. Construct empty directories from the known IDs.
    let plugin_data = output.join("data/plugins");
    for id in seen {
        fs::create_dir_all(package_files::data_directory(&plugin_data, &id).join("standard"))?;
    }
    let bundled = output.join("plugins");
    fs::create_dir(&bundled)?;
    for hash in programs {
        fs::rename(packages.join(&hash), bundled.join(hash))?;
    }
    work.close()?;
    Ok(())
}
