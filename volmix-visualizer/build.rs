//! Baut die mitgelieferten Presets ein: jede Datei unter assets/presets mit ihrem Pfad
//! dort, nach Pfad sortiert (`starter.rs` in `OUT_DIR`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const PRESETS: &str = "assets/presets";

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).expect("assets/presets").map(|e| e.expect("entry").path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            walk(&path, out);
        } else if path.extension().is_some_and(|x| x == "milk") {
            out.push(path);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed={PRESETS}");
    let root = std::fs::canonicalize(PRESETS).expect("assets/presets");
    let mut files = Vec::new();
    walk(&root, &mut files);
    let mut code = String::from("pub const STARTER: &[(&str, &[u8])] = &[\n");
    for path in &files {
        let id = path.strip_prefix(&root).expect("below the root").to_str().expect("UTF-8 name").replace('\\', "/");
        writeln!(code, "    ({id:?}, include_bytes!({:?})),", path.to_str().expect("UTF-8 path")).expect("write");
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out.join("starter.rs"), code).expect("starter.rs");
}
