use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    const THEMES_DIR: &str = "YAOBOW_EDITOR_KIT_THEMES_DIR";
    println!("cargo:rerun-if-env-changed={THEMES_DIR}");

    let mut sources = String::from("&[\n");
    if let Some(dir) = env::var_os(THEMES_DIR) {
        let dir = PathBuf::from(dir);
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut files = fs::read_dir(dir)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?;
        files.sort();
        for path in files {
            if path.extension().is_some_and(|ext| ext == "json") {
                sources.push_str(&format!("include_str!({path:?}),\n"));
            }
        }
    }
    sources.push_str("]\n");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR")).join("kit_themes.rs"),
        sources,
    )
}
