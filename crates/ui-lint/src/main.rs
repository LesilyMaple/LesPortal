use lesportal_ui_lint::{check_package, check_workspace, verify_engine};
use std::{
    env, io,
    path::Path,
    process::{Command, ExitCode},
};

fn staged(root: &Path, check: fn(&Path) -> io::Result<()>) -> io::Result<()> {
    // Honor GIT_INDEX_FILE, also for "git commit --only". Never run build scripts
    // from a staged tree or mix unstaged local edits into this check.
    let temp = tempfile::tempdir()?;
    let prefix = format!(
        "--prefix={}/",
        temp.path().to_string_lossy().replace('\\', "/")
    );
    let status = Command::new("git")
        .current_dir(root)
        .args(["checkout-index", "--all", &prefix])
        .status()?;
    if !status.success() {
        return Err(io::Error::other("无法读取 Git 暂存区"));
    }
    check(temp.path())
}

fn reviewed(root: &Path) -> io::Result<()> {
    let exe = env::current_exe()?;
    let verifier = exe
        .parent()
        .ok_or_else(|| io::Error::other("UI019"))?
        .join("Trust.ps1");
    if !Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(verifier)
        .arg("-Root")
        .arg(root)
        .status()?
        .success()
    {
        return Err(io::Error::other("error[UI019] 受保护文件未通过独立审核"));
    }
    check_workspace(root)
}

fn run() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let [mode] = args.as_slice()
        && mode == "runtime"
    {
        lesportal_ui_lint::runtime::validate().map_err(io::Error::other)?;
        println!("UI018 共享布局与交互约束通过");
        return Ok(());
    }
    if let [mode, root, exe] = args.as_slice()
        && mode == "verify-artifact"
    {
        lesportal_ui_lint::verify_artifact(Path::new(root), Path::new(exe))?;
        return Ok(());
    }
    if let [mode, root, package] = args.as_slice()
        && mode == "artifact-inputs"
    {
        let name = package
            .to_str()
            .ok_or_else(|| io::Error::other("Cargo 包名无效"))?;
        println!(
            "{}",
            lesportal_ui_lint::artifact_inputs(Path::new(root), name)?
        );
        return Ok(());
    }
    let [mode, path] = args.as_slice() else {
        return Err(io::Error::other(
            "用法 lesportal-ui-lint <workspace|package|staged|verify-workspace|verify-staged> <目录>\n     lesportal-ui-lint artifact-inputs <工作区> <Cargo 包名>",
        ));
    };
    let dir = Path::new(path);
    match mode.to_str() {
        Some("workspace") => check_workspace(dir)?,
        Some("package") => check_package(dir)?,
        Some("staged") => staged(dir, check_workspace)?,
        Some("reviewed-staged") => staged(dir, reviewed)?,
        Some("reviewed") => reviewed(dir)?,
        Some(op @ ("verify-staged" | "verify-workspace")) => {
            if op == "verify-staged" {
                staged(dir, verify_engine)?;
            } else {
                verify_engine(dir)?;
            }
            println!("lesportal-ui-lint-current-v1");
            return Ok(());
        }
        _ => return Err(io::Error::other("未知 UI 检查模式")),
    }
    println!(
        "UI 检查通过 · {} · {}",
        mode.to_string_lossy(),
        dir.display()
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("UI 检查失败\n{e}");
            ExitCode::FAILURE
        }
    }
}
