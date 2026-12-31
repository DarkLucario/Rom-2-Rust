//! Compare batch lookup against the original scan, including index construction.
use rom2rust::cmake_graph::parse_compile_commands;
use std::path::PathBuf;
use std::time::Instant;

fn main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let root = args.next().ok_or("expected source root")?;
    let cc = args.next().ok_or("expected compile_commands.json")?;
    let graph = parse_compile_commands(&cc, cc.parent().unwrap(), &root)?;
    let files: Vec<_> = graph
        .units
        .iter()
        .filter(|u| u.is_cpp && u.file.starts_with("src/"))
        .map(|u| &u.file)
        .collect();
    if files.is_empty() {
        return Err("no project C++ files".into());
    }
    let start = Instant::now();
    let original: Vec<_> = files
        .iter()
        .map(|file| graph.find_unit_for_file(&root.join(file), &root).unwrap())
        .collect();
    let scan = start.elapsed();
    let start = Instant::now();
    let index = graph.by_source();
    let indexed: Vec<_> = files
        .iter()
        .map(|file| index[&file.to_lowercase()])
        .collect();
    let batch = start.elapsed();
    for (a, b) in original.into_iter().zip(indexed) {
        assert!(std::ptr::eq(a, b));
    }
    println!(
        "{} identical lookups, scan {scan:?}, indexed {batch:?}",
        files.len()
    );
    Ok(())
}
