#[path = "build/files.rs"]
mod files;
#[path = "build/output.rs"]
mod output;

use std::{io, path::Path};

#[cfg(not(lesportal_ui_compiler))]
compile_error!(
    "UI015 · 请在项目根目录运行 crates/ui-lint/driver/Prepare.ps1，并保留工作区 rustc 包装器"
);

fn main() -> io::Result<()> {
    for file in ["Cargo.toml", "build.rs", "build", "src", "driver"] {
        println!("cargo:rerun-if-changed={file}");
    }
    println!("cargo:rerun-if-changed=ui.policy");
    for file in [
        "lesportal-ui-driver.exe",
        "lesportal-ui-compiler.exe",
        "lesportal-ui-tools.txt",
    ] {
        println!("cargo:rerun-if-changed=../../.cargo/{file}");
    }
    let root = Path::new("../..");
    let mut verify = std::process::Command::new("powershell.exe");
    verify.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        "driver/Trust.ps1",
        "-Root",
        "../..",
        "-Watch",
        "-CheckDriver",
    ]);
    if !root.join("crates/host/Cargo.toml").is_file() {
        verify.arg("-Template");
    }
    if !verify.status()?.success() {
        return Err(io::Error::other("UI019 · 规则或组件未通过独立签名校验"));
    }
    // Bootstrap without a cyclic build-dependency. The approved policy
    // already commits to every checker source, dependency and driver file.
    use sha2::{Digest, Sha256};
    let policy = std::fs::read_to_string("ui.policy")?;
    let body = policy.lines().take(5).collect::<Vec<_>>().join("\n") + "\n";
    println!(
        "cargo:rustc-env=LESPORTAL_UI_INPUTS={:x}",
        Sha256::digest(body.as_bytes())
    );
    let out = output::directory()?;
    let snapshot = || files::policy(Path::new(".")).map(output::snapshot);
    output::write(&out, &snapshot()?)?;
    output::publish(&out, &snapshot()?)
}
