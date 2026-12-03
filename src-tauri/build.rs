use std::fmt::Write as _;
use std::path::Path;

fn main() {
    tauri_build::build();
    embed_web_ui();
}

/// Embed the built React UI (`../dist`) so the API server can serve it without needing the
/// files next to the binary. A missing `dist` (e.g. before the first `npm run build`) just
/// yields an empty table and the server answers with a hint instead.
fn embed_web_ui() {
    let dist = Path::new("../dist");
    println!("cargo:rerun-if-changed=../dist");
    let mut entries = String::new();
    if dist.is_dir() {
        collect(dist, dist, &mut entries);
    }
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("web_assets.rs");
    let table = format!("pub static WEB_ASSETS: &[(&str, &[u8])] = &[\n{entries}];\n");
    std::fs::write(out, table).unwrap();
}

fn collect(root: &Path, dir: &Path, out: &mut String) {
    let mut paths: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect(root, &path, out);
        } else {
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            let abs = std::fs::canonicalize(&path).unwrap();
            writeln!(out, "    (\"/{rel}\", include_bytes!({:?})),", abs.to_string_lossy()).unwrap();
        }
    }
}
