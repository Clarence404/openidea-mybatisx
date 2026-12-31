//! 目录就是分层：上层可以用下层，反过来不行。这样改一处，看目录就知道会影响谁。
use std::path::Path;

/// 从下到上。`lib.rs` 和 `commands.rs` 在最上面，谁都能用。
const LAYERS: &[&str] = &[
    "syntax", "config", "project", "codegen", "sql", "features", "panel",
];

fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn a_layer_uses_only_the_layers_below_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut wrong = Vec::new();
    for (level, layer) in LAYERS.iter().enumerate() {
        let mut files = Vec::new();
        sources(&root.join(layer), &mut files);
        assert!(!files.is_empty(), "没有 {layer} 这一层了");
        for file in files {
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            // 测试可以从上面一直测到下面。
            if name == "tests.rs" || name.ends_with("_tests.rs") || name == "test_support.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            let code = text.split("#[cfg(test)]").next().unwrap();
            for above in &LAYERS[level + 1..] {
                if code.contains(&format!("crate::{above}::")) {
                    wrong.push(format!("{layer}/{name} 用了上层的 {above}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
