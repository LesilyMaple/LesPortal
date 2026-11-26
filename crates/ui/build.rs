use std::{collections::BTreeMap, env, fs, path::PathBuf};

fn main() {
    let mut resources = BTreeMap::new();
    for path in ["resources/zh-CN.json", "resources/host-zh-CN.json"] {
        println!("cargo:rerun-if-changed={path}");
        let content = fs::read(path).expect("read language resource");
        let entries: BTreeMap<String, String> =
            serde_json::from_slice(&content).expect("parse language resource");
        for (key, value) in entries {
            assert!(
                !resources.contains_key(&key),
                "duplicate language key: {key}"
            );
            resources.insert(key, value);
        }
    }
    let mut source = String::from("#[macro_export] macro_rules! zh {\n");
    for (key, value) in resources {
        source.push_str(&format!("({key:?}) => {{ {value:?} }};\n"));
    }
    source.push_str("}\n");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("strings.rs"),
        source,
    )
    .expect("write language module");
}
