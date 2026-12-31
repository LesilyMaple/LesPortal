use super::{invalid, new_directory, write};
use lesportal_protocol::Manifest;
use std::{fs, io, path::Path};

pub(super) const FILES: &[(&str, &[u8])] = ::core::include!(::core::concat!(
    ::core::env!("OUT_DIR"),
    "/template_files.rs"
));

pub(super) fn create(kind: &str, id: &str, destination: &Path) -> io::Result<()> {
    let prefix = match kind {
        "minimal" => "sdk/examples/minimal/",
        "ai" => "sdk/examples/ai/",
        "action" => "sdk/examples/action/",
        "background" => "sdk/examples/background/",
        "window" => "examples/process-plugin/",
        _ => {
            return Err(invalid(
                "种类须为 minimal、action、ai、background 或 window",
            ));
        }
    };
    let mut members = vec!["plugin", "crates/protocol", "crates/ui-lint"];
    if kind == "window" {
        members.push("crates/ui");
    } else {
        members.push("sdk/runtime");
    }
    new_directory(destination, |root| {
        let workspace = format!(
            r#"[workspace]
members = {members:?}
default-members = ["plugin"]
resolver = "3"

[workspace.metadata.lesportal]
ui-check = 1

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.100"
publish = false
"#
        );
        fs::write(root.join("Cargo.toml"), workspace)?;
        for &(path, bytes) in FILES {
            if path.starts_with("crates/protocol/")
                || path.starts_with("crates/ui-lint/")
                || (kind == "window" && path.starts_with("crates/ui/"))
                || (kind != "window" && path.starts_with("sdk/runtime/"))
                || matches!(
                    path,
                    "Cargo.lock" | "rust-toolchain.toml" | ".cargo/config.toml"
                )
            {
                write(root, Path::new(path), bytes)?;
            } else if let Some(relative) = path.strip_prefix(prefix) {
                let dest = Path::new("plugin").join(relative);
                match relative {
                    "Cargo.toml" => {
                        // A template moves from examples/process-plugin or sdk/examples/<kind>
                        // to plugin/. Relocate both Cargo dependencies and package.build.
                        let crates = format!(
                            "{}crates/",
                            "../".repeat(Path::new(prefix).components().count())
                        );
                        let text = std::str::from_utf8(bytes)
                            .map_err(io::Error::other)?
                            .replace(&crates, "../crates/")
                            .replace("../../runtime", "../sdk/runtime");
                        // The repository example may also publish sibling binaries. A generated project
                        // contains only its own main.rs; Cargo auto-discovers that one target.
                        let mut other_binary = false;
                        let text = text
                            .lines()
                            .filter(|line| {
                                if line.trim_start().starts_with('[') {
                                    other_binary = line.trim() == "[[bin]]";
                                }
                                !other_binary
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        write(root, &dest, text.as_bytes())?;
                    }
                    "package/manifest.json" => {
                        let mut value = lesportal_protocol::parse_json(bytes)?;
                        value["pluginId"] = id.into();
                        value["version"] = "0.1.0".into();
                        let manifest =
                            serde_json::to_vec_pretty(&value).map_err(io::Error::other)?;
                        Manifest::parse(&manifest)?;
                        write(root, &dest, &manifest)?;
                    }
                    _ => write(root, &dest, bytes)?,
                }
            }
        }
        for (name, input) in [
            ("fixtures/selection.json", r#"{"text":"合成选中文字"}"#),
            ("fixtures/missing-ocr.json", r#"{"text":"","source":"ocr"}"#),
            ("fixtures/empty.json", "{}"),
        ] {
            write(root, Path::new(name), input.as_bytes())?;
        }
        if kind == "window" {
            use lesportal_ui_lint::foundation;
            write(
                root,
                Path::new(foundation::BASELINE),
                foundation::embedded(FILES)?.as_bytes(),
            )?;
        }
        // Validate the relocated package and build hooks before publishing the tree.
        lesportal_ui_lint::check_package(&root.join("plugin"))
    })?;
    println!("已创建 {kind} 工程 {} · {id}", destination.display());
    println!(
        "首次构建前，在新工程根目录运行 powershell -NoProfile -ExecutionPolicy Bypass -File crates/ui-lint/driver/Prepare.ps1"
    );
    Ok(())
}
