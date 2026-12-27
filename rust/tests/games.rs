//! The ROM side on real games of this PC, against the Python version. Nothing runs without them:
//! ROM2RUST_ROM=game.gba ROM2RUST_WORK=its work folder (only read) ROM2RUST_KEEP=where Python's answers stay for the next time.
use std::path::{Path, PathBuf};
use std::process::Command;

use rom2rust::{rom_calls, rom_data};
use serde_json::Value;

mod both;

struct Game { rom: PathBuf, work: PathBuf, keep: PathBuf }

fn game() -> Option<Game> {
    let get = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let game = Game { rom: get("ROM2RUST_ROM")?, work: get("ROM2RUST_WORK")?, keep: get("ROM2RUST_KEEP")? };
    std::fs::create_dir_all(&game.keep).unwrap();
    Some(game)
}

impl Game {
    /// A copy of what Ghidra wrote, and of the snapshot. True when it is new.
    fn copy(&self, name: &str) -> (PathBuf, bool) {
        let to = self.keep.join(name);
        if to.is_dir() {
            return (to, false);
        }
        for (folder, files) in [("recovered", &["functions.tsv", "memory.tsv", "pcode.tsv", "recovered.c"][..]), ("snapshot", &[])] {
            std::fs::create_dir_all(to.join(folder)).unwrap();
            for e in std::fs::read_dir(self.work.join(folder)).unwrap().flatten().filter(|e| e.path().is_file()) {
                let name = e.file_name().into_string().unwrap();
                if files.is_empty() || files.contains(&name.as_str()) {
                    std::fs::copy(e.path(), to.join(folder).join(name)).unwrap();
                }
            }
        }
        (to, true)
    }
}

fn python(code: &str, args: &[&Path]) {
    let code = format!("import sys, json; from pathlib import Path; sys.path.insert(0, sys.argv[1])\nfrom pipeline import cards, rom_calls, rom_data\n{code}");
    assert!(Command::new("python").args(["-X", "utf8", "-c", &code]).arg(both::repo()).args(args).status().unwrap().success());
}

fn same(new: &Path, old: &Path) {
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default().replace("\r\n", "\n");
    let (a, b) = (read(new), read(old));
    if a != b {
        let (x, y): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
        let bad: Vec<usize> = (0..x.len().max(y.len())).filter(|i| x.get(*i) != y.get(*i)).collect();
        let shown: String = bad.iter().take(12).map(|i| format!("\n{i}\n new {:.300}\n old {:.300}", x.get(*i).unwrap_or(&"-"), y.get(*i).unwrap_or(&"-"))).collect();
        panic!("{} of {} lines of {} differ{shown}", bad.len(), y.len(), new.display());
    }
}

#[test]
fn the_data_of_a_rom() {
    let Some(g) = game() else { return };
    let (old, fresh) = g.copy("old");
    if fresh {
        python("rom_data.scan(Path(sys.argv[2], 'recovered'), Path(sys.argv[3]))", &[&old, &g.rom]);
    }
    let _ = std::fs::remove_dir_all(g.keep.join("new"));
    let new = g.copy("new").0.join("recovered");
    let began = std::time::Instant::now();
    rom_data::scan(&new, &g.rom, &|x| println!("{x}")).unwrap();
    println!("{:.1} s", began.elapsed().as_secs_f64());
    let old = old.join("recovered");
    ["watch.tsv", "unpackers.json", "pieces.tsv"].iter().for_each(|x| same(&new.join(x), &old.join(x)));
    both::same_files(&new.join("data"), &old.join("data"));
}

#[test]
fn what_is_known_of_the_functions() {
    let Some(g) = game() else { return };
    let (new, old) = (g.keep.join("calls.new.json"), g.keep.join("calls.old.json"));
    if !old.is_file() {
        python("k = rom_calls.functions(Path(sys.argv[2], 'recovered'))\nPath(sys.argv[3]).write_text(json.dumps([[f['name'], f['address'], f['thumb'], f['arguments'], f['result'], f['c'], [list(x) for x in f['memory']], ''] for f in k.values()], indent=0), 'utf-8')\nPath(sys.argv[3] + '.rs').write_text(rom_calls.calls_file(k, {}), 'utf-8')", &[&g.work, &old]);
    }
    let known = rom_calls::functions(&g.work.join("recovered")).unwrap();
    let all: Vec<Value> = known.values().map(|f| serde_json::json!([f.name, f.address, f.thumb, f.arguments, f.result, f.c, f.memory, ""])).collect();
    std::fs::write(&new, rom2rust::json::indented(&all.into(), 0, true)).unwrap();
    same(&new, &old);
    let new = g.keep.join("calls.new.json.rs");
    std::fs::write(&new, rom_calls::calls_file(&known, &Default::default())).unwrap();
    same(&new, &g.keep.join("calls.old.json.rs"));
}
