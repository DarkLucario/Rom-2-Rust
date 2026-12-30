//! Lists the files that the program carries with it: what the pipeline compiles, or copies into projects. src/packed.rs unpacks them.
use std::path::{Path, PathBuf};

const PACKED: [&str; 10] = ["platforms.json", "compare_engine", "rom_engine", "ghidra_scripts", "console_base", "game_base", "controller_files", "widescreen_files", "rom_files", "pokemon_files"];

fn below(p: &Path, out: &mut Vec<PathBuf>) {
    if p.is_file() {
        return out.push(p.into());
    }
    for e in std::fs::read_dir(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())).map(|e| e.unwrap()) {
        if !["target", "build", "__pycache__"].iter().any(|x| e.file_name() == *x) { // what somebody built there does not belong to it
            below(&e.path(), out);
        }
    }
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut all = vec![];
    for name in PACKED {
        println!("cargo::rerun-if-changed={}", root.join(name).display());
        below(&root.join(name), &mut all);
    }
    all.sort();
    let rows: String = all.iter().map(|p| format!("    ({:?}, include_bytes!({p:?})),\n", p.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/"))).collect();
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("packed.rs"), format!("[\n{rows}]")).unwrap();
}
