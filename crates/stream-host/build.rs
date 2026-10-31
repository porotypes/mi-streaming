use std::{env, fs, path::Path};
fn main() {
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../desktop-ui/dist");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(base, &p, out);
                } else {
                    out.push((
                        p.strip_prefix(base)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/"),
                        p.canonicalize().unwrap().to_string_lossy().into_owned(),
                    ));
                }
            }
        }
    }
    walk(&root, &root, &mut files);
    files.sort();
    let mut text = String::from("static UI_ASSETS: &[(&str, &[u8])] = &[\n");
    for (name, path) in files {
        text.push_str(&format!("({name:?}, include_bytes!({path:?})),\n"));
    }
    text.push_str("];\n");
    fs::write(
        Path::new(&env::var("OUT_DIR").unwrap()).join("ui_assets.rs"),
        text,
    )
    .unwrap();
}
