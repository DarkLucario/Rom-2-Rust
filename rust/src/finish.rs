//! The end of a card: its comparison with the original, the check that it passes, and what becomes of one that cannot be done.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};

use crate::cards::{BESIDE, BETTER, DATA, Now, REST, STUCK, WAITING, card, cards, carried, file, from_c, id, inputs, list, load, module as module_of, note, part, plain_name, progress, read_json, remove, save, save_cards, state, strs, test_name, text};
use crate::common::{Res, any_text, commas, file_name, head, plain, resolve, stem, tail, write_plain, write_text};
use crate::compare::{self, ASK, CASES, KIT};
use crate::leash::{Out, Problem, Program};
use crate::source::re;
use crate::split::{all_words, cut, span, strip};
use crate::tables::{self, Wrong};
use crate::{cmd, common, flame, history, json as python, kit, leash, listing, rom_calls, rom_data, sources, stubs};

/// The test that somebody has to finish by hand, when the pipeline could not write the whole comparison.
const COMPARE: &str = include_str!("../texts/compare.rs");

/// What each function of a card said: whether it is the same as the original, and the output.
pub type Results = IndexMap<String, (bool, String)>;

fn at(p: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", p.display())
}

// ---- One run at a time ----

static HELD: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);

/// One step at a time per work folder: two chats that write the same files would spoil them. The lock ends with the process.
pub struct Turn { held: Option<PathBuf>, _lock: Option<flame::Alone> }

impl Turn {
    pub fn take(dest: &Path) -> Res<Turn> {
        let here = resolve(dest).unwrap_or_else(|_| dest.into()).join(DATA);
        if !here.is_dir() || HELD.lock().unwrap().contains(&here) {
            return Ok(Turn { held: None, _lock: None });
        }
        let lock = flame::Alone::wait(&here.join("lock"), 1200, Duration::from_millis(500), || eprintln!("Another run is working on this project. Waiting for it..."))
            .map_err(|_| "Another run has been working on this project for ten minutes. Try again when it is done.")?;
        HELD.lock().unwrap().push(here.clone());
        Ok(Turn { held: Some(here), _lock: Some(lock) })
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(here) = &self.held {
            HELD.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x != here);
        }
    }
}

// ---- The comparison ----

/// Runs this with a deep stack: C can nest deeply.
pub fn deep<R: Send>(work: impl FnOnce() -> R + Send) -> R {
    std::thread::scope(|s| match std::thread::Builder::new().stack_size(512 << 20).spawn_scoped(s, work).map(|t| t.join()) {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => std::panic::resume_unwind(e),
        Err(e) => panic!("no thread: {e}"),
    })
}

fn flags(data: &Value) -> Vec<OsString> {
    common::c_flags(Path::new(text(data, "root")), &strs(data, "flags"))
}

// Use only project-local search paths for a C unit. Host flags and existing
// header search order take precedence over the target's build settings.
fn comparison_flags(data: &Value, source: &str) -> Vec<OsString> {
    let mut args = flags(data);
    let root = Path::new(text(data, "root"));
    let db = Path::new(text(data, "cmake_compile_commands"));
    if source.ends_with(".c") && db.is_file()
        && let Some((_, unit)) = crate::cmake_graph::load_unit_for_source(&root.join(source), Some(db), Some(root))
    {
        for dir in unit.includes {
            if dir.is_dir() && (dir.starts_with(root) || db.parent().is_some_and(|build| dir.starts_with(build)))
                && !args.iter().any(|arg| arg == dir.as_os_str())
            {
                args.extend(cmd!["-idirafter", dir]);
            }
        }
    }
    args
}

/// All that make_kit needs to know.
pub fn kit_job(dest: &Path, data: &Value, c: &Value, project: &Path, clang: &Path) -> Res<Value> {
    let (kept, calls) = (resolve(dest).map_err(at(dest))?.join(DATA).join("compare").join(id(c)), project.join("src").join("c_calls.rs")); // the pipeline's own copy, so an edited test cannot pass
    std::fs::create_dir_all(&kept).map_err(at(&kept))?;
    let flags: Vec<String> = comparison_flags(data, file(c)).iter().map(|x| x.to_string_lossy().into_owned()).collect();
    Ok(json!({"root": data["root"], "file": c["file"], "lines": c["lines"], "clang": clang.to_string_lossy(), "flags": flags, "prepare": text(data, "prepare"), "inputs": inputs(dest, c)?,
        "dll": kept.join(test_name(id(c)) + ".dll").to_string_lossy(), "module": module_of(id(c)), "calls": if calls.is_file() { any_text(&calls)? } else { String::new() }, "crate": rom_calls::crate_name(project)?}))
}

/// Lets the pipeline write the whole comparison. None when no function here can be tested with random inputs.
fn generate(dest: &Path, data: &mut Value, c: &Value, project: &Path, clang: &Path, given: Option<Value>) -> Res<Option<String>> {
    if rom_calls::from_rom(data, c) {
        return generate_rom(dest, data, c, project, given);
    }
    if data["platform"] == "apk" && matches!(text(c, "language"), "java" | "kotlin") {
        return crate::apk::prepare_verification(dest, data, c, project).map(Some);
    }
    let (cid, name, job) = (id(c), test_name(id(c)), kit_job(dest, data, c, project, clang)?);
    let (module, kept, src) = (module_of(cid), dest.join(DATA).join("compare").join(cid), project.join("src"));
    let mut made = json!({});
    for given in given.map(Some).into_iter().chain([None]) {
        made = given.unwrap_or_else(|| deep(|| kit::make_kit(&job)));
        let items: IndexMap<String, IndexMap<String, String>> = made.get("items").and_then(|x| serde_json::from_value(x.clone()).ok()).unwrap_or_default();
        match items.iter().try_for_each(|(file, items)| stubs::add_items(&src.join(file), items)) {
            Ok(()) => break,
            Err(e) => made = json!({"why": head(&e, 600), "entry": null}), // made at the same moment as another card's, both can have chosen one name: the second try knows of the first
        }
    }
    part(data, "why_manual")[cid] = made["why"].clone();
    let Some(entry) = made["entry"].as_object().cloned() else { return Ok(None) };
    let stub = src.join(module.clone() + ".rs");
    modules(project, &["c_calls", "c_globals", "c_types", &module])?;
    write_plain(&kept.join(name.clone() + ".rs"), text(&made, "test"))?;
    write_plain(&kept.join("stub.rs"), text(&made, "stub"))?;
    write_text(&kept.join("code.json"), &python::dumps(&made["code"]))?; // shown next to the port when a check fails
    write_text(&kept.join("drafts.json"), &python::indented(&made["drafts"], 1, true))?;
    if !stub.is_file() {
        std::fs::copy(kept.join("stub.rs"), &stub).map_err(at(&stub))?;
    }
    part(data, "original")[cid] = "generated".into();
    let (same, old, build): (HashSet<&str>, _, _) = (cards(data).iter().filter(|x| file(x) == file(c)).map(id).collect(), plain_name(file(c)) + ".lib", project.join("build.rs"));
    if build.is_file() && !data["original"].as_object().into_iter().flatten().any(|(k, v)| v == "ready" && same.contains(k.as_str())) { // an earlier try linked the original for a test by hand
        let (was, line) = (any_text(&build)?, Regex::new(&format!(r#"\n[^\n]*rustc-link-arg-tests[^\n]*"{}"\);"#, regex::escape(&old))).unwrap());
        if line.is_match(&was) {
            write_plain(&build, &line.replace_all(&was, ""))?;
            let _ = std::fs::remove_file(project.join("original").join(&old));
        }
    }
    let place = project.to_string_lossy().into_owned();
    let mut all = json!({"project": place});
    all.as_object_mut().unwrap().extend(entry);
    part(data, "generated")[cid] = all;
    let mut ported = stubs::Ported::new();
    for (k, v) in data["generated"].as_object().into_iter().flatten().filter(|(_, v)| text(v, "project") == place) {
        ported.extend(exports(v).into_iter().map(|(a, f)| (a, (module_of(k), f))));
    }
    stubs::join_ports(&src.join("c_calls.rs"), &ported)?;
    save_cards(dest, data)?;
    restore(dest, cid, project)?;
    let mut out = vec![format!("The comparison is written and ready: {} function(s), {CASES} random inputs each.", list(&made["entry"], "compared").len()), format!("Write only the Rust bodies in {}", stub.display()), "The C types are in src/c_types.rs. Do not write or edit a test for this card.".into()];
    let aside = dest.join(DATA).join("aside").join(module + ".rs");
    if aside.is_file() {
        out.push(format!("An earlier try is in {}. Do not trust it.", aside.display()));
    }
    Ok(Some(out.join("\n") + &format!("\nThen: rom2rust work \"{}\" done {cid}\nUse that command for every test run. It compiles, tests, and lists every function that differs, with the original C beside your port.", dest.display())))
}

/// The names under which other cards call these ports.
pub fn exports(made: &Value) -> IndexMap<String, String> {
    made["exports"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect()
}

/// The same for a card that was recovered from a GBA, DS or PSP program: the ROM's own functions are the original.
fn generate_rom(dest: &Path, data: &mut Value, c: &Value, project: &Path, given: Option<Value>) -> Res<Option<String>> {
    let (cid, kept, module) = (id(c), dest.join(DATA).join("compare").join(id(c)), module_of(id(c)));
    std::fs::create_dir_all(&kept).map_err(at(&kept))?;
    let mut made = match given.map_or_else(|| rom_calls::build(dest, data, c, project, &kept), Ok) {
        Ok(made) => made,
        Err(e) => {
            part(data, "why_manual")[cid] = head(&format!("RuntimeError: {e}"), 600).into();
            return Ok(None);
        }
    };
    rom_calls::keep_whole(data, &mut made); // found out once for the whole ROM
    let said = |v: &Value| v.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_owned))).collect::<Vec<_>>();
    part(data, "why_manual")[cid] = said(&made["not_compared"]).iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("; ").into();
    if list(&made, "compared").is_empty() {
        return Ok(None);
    }
    if crate::psp_calls::is_psp(data) {
        modules(project, &["psp", &module])?;
        crate::psp_calls::shared_files(project)?;
    } else {
        modules(project, &["gba", "rom_calls", &module])?;
        rom_calls::shared_files(project, rom_calls::of_nds(data))?;
    }
    let port = project.join("src").join(module + ".rs");
    if !port.is_file() {
        std::fs::copy(kept.join("stub.rs"), &port).map_err(at(&port))?;
    }
    part(data, "original")[cid] = "generated".into();
    made["project"] = project.to_string_lossy().into();
    part(data, "generated")[cid] = made.clone();
    rom_calls::write_calls(data, project)?;
    save_cards(dest, data)?;
    restore(dest, cid, project)?;
    let low: String = said(&made["low"]).iter().map(|(n, k)| format!("\nNo input was found that reaches all of {n}: only {k}% of it is compared.")).collect();
    Ok(Some(format!("The comparison with the ROM is ready: {} function(s), {}% of their code is reached.{low}\nWrite only the Rust bodies in {}\n\
        How to write them is in src/GUIDE.md. Do not write or edit a test for this card.\nThen: rom2rust work \"{}\" done {cid}\n\
        Use that command for every test run. It compiles, tests, and lists every function that differs, with the pseudo-C beside your port.", list(&made, "compared").len(), made["coverage"], port.display(), dest.display())))
}

/// Declares these files in lib.rs.
fn modules(project: &Path, names: &[&str]) -> Res<()> {
    re!(NOTES, r"\A(?:\s*(?://![^\n]*|#!\[[^\n]*\])\n)*"); // crate notes must stay first
    let lib = project.join("src").join("lib.rs");
    let was = if lib.is_file() { any_text(&lib)? } else { String::new() };
    let add: Vec<String> = names.iter().filter(|m| !Regex::new(&format!(r"(?m)^\s*pub mod {m};")).unwrap().is_match(&was)).map(|m| format!("pub mod {m};\n")).collect();
    if !add.is_empty() {
        let (first, rest) = was.split_at(NOTES.find(&was).map_or(0, |m| m.end()));
        write_plain(&lib, &format!("{first}{}{rest}", add.concat()))?;
    }
    Ok(())
}

/// The file with the comparison of this card: the original as a library, or the records of the ROM.
fn original_file(kept: &Path, cid: &str) -> String {
    let rec = test_name(cid) + ".rec";
    if kept.join(&rec).is_file() { rec } else { test_name(cid) + ".dll" }
}

/// Puts the pipeline's own copy of the comparison into the Rust project.
pub fn restore(dest: &Path, cid: &str, project: &Path) -> Res<()> {
    let kept = dest.join(DATA).join("compare").join(cid);
    for (file, folder) in [(test_name(cid) + ".rs", "tests"), (original_file(&kept, cid), "original")] {
        let to = project.join(folder);
        std::fs::create_dir_all(&to).map_err(at(&to))?;
        let (from, to) = (kept.join(&file), to.join(&file));
        let new = std::fs::read(&from).map_err(at(&from))?;
        if std::fs::read(&to).ok().as_ref() != Some(&new) {
            kit::free(&to);
            std::fs::write(&to, new).map_err(at(&to))?;
        }
    }
    Ok(())
}

/// The compiler's options, and the program's own prepare script (--prepare=FILE) that makes its sources ready for a normal compiler. Both are remembered.
fn options(data: &mut Value, extra: &[String]) -> Res<()> {
    if let Some(prepare) = extra.iter().find_map(|x| x.strip_prefix("--prepare=")).filter(|x| !x.is_empty()) {
        let p = Path::new(prepare);
        if !p.is_file() {
            return Err(format!("There is no such prepare script: {prepare}"));
        }
        data["prepare"] = resolve(p).map_err(at(p))?.to_string_lossy().into();
    }
    let rest: Vec<&String> = extra.iter().filter(|x| !x.starts_with("--prepare=")).collect();
    if !rest.is_empty() { // options such as -DNAME=1 count for the whole program
        data["flags"] = json!(rest);
    }
    Ok(())
}

// ---- The data of a program ----

/// Does all data cards of a program: packs the tables, puts them in the Rust project, and proves them against the linked original.
pub fn carry(dest: &Path, project: &Path, extra: &[String]) -> Res<String> {
    let _turn = Turn::take(dest)?;
    let (dest, project) = (&resolve(dest).map_err(at(dest))?, &common::rust_project(project)?);
    let (mut data, mut status) = load(dest)?;
    options(&mut data, extra)?;
    save_cards(dest, &data)?;
    let began = Instant::now();
    let set = |status: &mut Value, cid: &str, entry: Value| -> Res<()> {
        let before = status.get(cid).cloned().unwrap_or(json!({}));
        if before["state"] != entry["state"] {
            note(dest, cid, &entry, &before)?;
        }
        status[cid] = entry;
        Ok(())
    };
    let mut count: HashMap<String, usize> = HashMap::new();
    if rom_data::from_rom(&data) {
        for (cid, entry) in rom_data::carry(&data, project)? {
            *count.entry(text(&entry, "state").into()).or_default() += 1;
            set(&mut status, &cid, entry)?;
        }
        save(dest, &status)?;
        let count = |x: &str| count.get(x).copied().unwrap_or(0);
        return Ok(format!("Data: {} cards done: each piece is now a file in assets/ and stands for exactly the bytes of the ROM. {} are not done, mostly because nobody knows yet what they are. ({} s)\n{}", count("done"), count("partial"), began.elapsed().as_secs(), progress(dest)?));
    }
    let (root, clang, keep, flags) = (Path::new(text(&data, "root")), common::clang()?, dest.join(DATA).join("data"), flags(&data));
    let all: IndexMap<&str, &Value> = cards(&data).iter().filter(|c| carried(&data, c)).map(|c| (id(c), c)).collect();
    // Every compiled file has tables, also those without a data card. Without them the port would run with empty tables.
    let others: BTreeSet<String> = cards(&data).iter().filter(|c| file(c).ends_with(".c") && c["recovered"] != true).map(|c| file(c).to_owned()).chain(sources::assembly(root)).collect();
    if all.is_empty() && others.is_empty() {
        return Err("There is nothing from C source here.".into());
    }
    let (mut left, mut turn, mut made, mut numbers): (_, _, HashSet<String>, IndexMap<String, u64>) = (all.clone(), 0, HashSet::new(), IndexMap::new());
    let (mut said, mut loose): (HashMap<String, Value>, BTreeSet<String>) = Default::default();
    while !left.is_empty() || turn == 0 { // a header can be in several files: when the first one leaves it out, try the next
        let mut units: IndexMap<String, Vec<tables::Card>> = IndexMap::new();
        for c in left.values() {
            if let Some(unit) = sources::users(root, file(c))?.get(turn) {
                units.entry(unit.clone()).or_default().extend(tables::Card::of(c));
            }
        }
        if turn == 0 {
            others.iter().for_each(|unit| { units.entry(unit.clone()).or_default(); });
        }
        units.sort_by(|_, a, _, b| b.len().cmp(&a.len()));
        let one = |numbers: &IndexMap<String, u64>, i: usize| tables::make(&clang, &flags, root, units.get_index(i).unwrap().0, &units[i], text(&data, "prepare"), &keep, numbers);
        let first = compare::each(5, units.len(), |i| one(&numbers, i));
        first.iter().flatten().for_each(|r| numbers.extend(r.numbers.clone()));
        let late = |i: usize| match &first[i] {
            Err(Wrong::Later(_)) => true,
            Ok(r) => units.get_index(i).unwrap().0.ends_with(".s") && r.outside.iter().any(|n| numbers.contains_key(n)),
            _ => false,
        };
        let again: Vec<usize> = (0..units.len()).filter(|i| late(*i)).collect();
        let second = compare::each(5, again.len(), |k| one(&numbers, again[k]));
        let done = first.into_iter().enumerate().filter(|(i, _)| !again.contains(i)).chain(again.iter().copied().zip(second)).collect::<Vec<_>>();
        for (i, result) in done {
            let (unit, cards) = units.get_index(i).unwrap();
            match result {
                Err(Wrong::Later(e) | Wrong::Other(e)) => {
                    let e = head(&e, 400);
                    if cards.is_empty() {
                        loose.insert(format!("  {unit}: {}", head(e, 160)));
                    }
                    for c in cards {
                        said.insert(c.id.clone(), json!({"ok": false, "seen": true, "why": format!("{unit}: {e}"), "unit": unit}));
                    }
                }
                Ok(r) => {
                    for c in cards {
                        if !said.contains_key(&c.id) || r.cards[&c.id]["seen"] == true {
                            let mut one = r.cards[&c.id].clone();
                            one["unit"] = unit.as_str().into();
                            one["file"] = r.file.into();
                            said.insert(c.id.clone(), one);
                        }
                    }
                    if r.file {
                        made.insert(tables::unit_name(unit));
                    }
                }
            }
        }
        turn += 1;
        for cid in left.clone().into_keys() {
            if said.get(cid).is_some_and(|x| x["seen"] == true) || sources::users(root, file(left[cid]))?.len() <= turn {
                left.shift_remove(cid);
            }
        }
    }
    for old in std::fs::read_dir(&keep).into_iter().flatten().flatten().map(|e| e.path()) {
        if file_name(&old).contains('.') && !made.contains(&stem(&old)) {
            std::fs::remove_file(&old).map_err(at(&old))?;
        }
    }
    let (mut proof, mut nowhere) = (IndexMap::new(), vec![]);
    if !made.is_empty() {
        tables::install(project, &keep, &mut nowhere)?;
        proof = tables::prove(project)?;
    }
    let mut bad = vec![];
    for cid in all.keys() {
        let r = said.get(*cid).cloned().unwrap_or_else(|| json!({"ok": true, "seen": false}));
        let (seen, unit) = (r["seen"] == true, tables::unit_name(text(&r, "unit")));
        let wrong = if !seen || r["file"] != true { String::new() } else { proof.get(&unit).cloned().unwrap_or_else(|| "its test did not run".into()) };
        let entry = if !seen {
            json!({"state": "unused", "reason": "This version of the program leaves it out."})
        } else if r["ok"] != true || !wrong.is_empty() {
            let why = Some(text(&r, "why")).filter(|x| !x.is_empty()).unwrap_or(&wrong);
            bad.push(format!("  {cid}: {}", head(why, 600)));
            json!({"state": "partial", "part": head(why, 600)})
        } else {
            let bytes = r["bytes"].as_u64().unwrap_or(0) as usize;
            json!({"state": "done", "proven": true, "check": format!("cargo test --test original_data {unit}"), "cwd": project.to_string_lossy(), "passed": 1,
                "note": if bytes > 0 { format!("{} bytes", commas(bytes)) } else { "no bytes of its own: only names, already worked into the tables that use them".into() }})
        };
        *count.entry(text(&entry, "state").into()).or_default() += 1;
        set(&mut status, cid, entry)?;
    }
    save(dest, &status)?;
    let count = |x: &str| count.get(x).copied().unwrap_or(0);
    let mut out = vec![format!("Data: {} cards done, all their bytes and pointers match the original. {} are not in this version of the program. {} not done. ({} s)", count("done"), count("unused"), count("partial"), began.elapsed().as_secs())];
    out.extend(bad.iter().take(15).cloned());
    if bad.len() > 15 {
        out.push(format!("  and {} more", bad.len() - 15));
    }
    if !loose.is_empty() {
        out.push(format!("Files without a data card whose tables could not be carried over: {}", loose.len()));
        out.extend(loose.into_iter().take(12));
    }
    if !nowhere.is_empty() {
        out.push(format!("The tables lead to {} functions or variables that are not in the port. The program crashes when it uses one: {}", nowhere.len(), nowhere[..nowhere.len().min(40)].join(", ")));
    }
    out.extend(["The tables are in src/c_data.rs. Call c_data::connect() once when the program starts.".into(), progress(dest)?]);
    Ok(out.join("\n"))
}

// ---- The original beside the port ----

/// Tells OpenCode to refuse edits to the original, the cards and the comparisons. Only in a project folder of the pipeline's own, and only once: the file is the user's to change.
pub fn protect(dest: &Path, project: &Path) -> Res<()> {
    let Some(top) = history::home(dest)? else { return Ok(()) };
    if top.join("opencode.json").exists() || top.join("opencode.jsonc").exists() {
        return Ok(());
    }
    let (data, top) = (load(dest)?.0, resolve(&top).map_err(at(&top))?);
    let slashes = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let below: Vec<String> = [Path::new(text(&data, "root")), dest, project].into_iter().filter_map(|p| Some(slashes(resolve(p).ok()?.strip_prefix(&top).ok()?))).collect();
    let [source, cards, port] = &below[..] else { return Ok(()) };
    if below.iter().any(String::is_empty) {
        return Ok(());
    }
    let mut never = vec![format!("{source}/*"), format!("{cards}/*"), format!("{port}/tests/original_*"), format!("{port}/original/*")];
    never.extend(["c_types.rs", "c_globals.rs", "c_calls.rs", "gba.rs", "rom_calls.rs"].map(|x| format!("{port}/src/{x}")));
    never.extend(crate::psp_calls::is_psp(&data).then(|| format!("{port}/src/psp.rs")));
    let rules: Vec<Value> = never.iter().flat_map(|n| [n.clone(), format!("{}/{n}", slashes(&top))]).map(|x| json!({"action": "edit", "resource": x, "effect": "deny"})).collect();
    write_plain(&top.join("opencode.json"), &(python::indented(&json!({"$schema": "https://opencode.ai/config.json", "permissions": rules}), 2, true) + "\n"))
}

/// The settings of the Rust project for its comparisons.
fn settings(project: &Path, from_rom: bool) -> Res<()> {
    let file = project.join("Cargo.toml");
    let was = any_text(&file)?;
    if was.contains("[profile.test]") {
        return Ok(());
    }
    let dev = if from_rom && !was.contains("[profile.dev]") { "\n[profile.dev]\noverflow-checks = false\n" } else { "" }; // its numbers wrap everywhere, as on the console
    write_plain(&file, &format!("{}\n\n[profile.test]\nopt-level = 1\ndebug-assertions = false  # C reads odd addresses. Rust would end the test there, before anything is compared\noverflow-checks = {}\n{dev}", was.trim_end_matches('\n'), !from_rom))
}

/// Builds the card's original C file for this PC and links it into a comparison test in the Rust project.
pub fn original(dest: &Path, cid: &str, project: &Path, extra: &[String], made: Option<Value>) -> Res<String> {
    re!(PROTO, r"(?m)^([A-Za-z_][^\n;{}=#]*\([^;{}]*\))\s*\{");
    re!(SPACES, r"\s+");
    let _turn = Turn::take(dest)?;
    let dest = &resolve(dest).map_err(at(dest))?;
    let (mut data, mut status) = load(dest)?;
    options(&mut data, extra)?;
    let is_apk_jvm = |c: &Value| data["platform"] == "apk" && matches!(text(c, "language"), "java" | "kotlin");
    let Some(c) = card(&data, cid).cloned().filter(|c| from_c(&data, c) || carried(&data, c) || is_apk_jvm(c)) else {
        let gba = [".gba", ".agb"].contains(&common::ending(Path::new(text(&data, "source"))).as_str());
        return Err(if gba { "This GBA ROM was split by an older version. Run rom2rust split again, then this." } else { "This works for cards from a C source file, a GBA or DS ROM, or an APK/AAB." }.into());
    };
    if carried(&data, &c) {
        return Err(format!("Nothing to write for a data card. The pipeline does them all: rom2rust work \"{}\" data \"{}\"", dest.display(), project.display()));
    }
    if is_apk_jvm(&c) {
        let project = &common::rust_project(project)?;
        return crate::apk_verify::prepare(dest, &mut data, &c, project);
    }
    let project = &common::rust_project(project)?;
    let (from_rom, next) = (rom_calls::from_rom(&data, &c), format!("Take the next card now: rom2rust work \"{}\" next", dest.display()));
    settings(project, from_rom)?;
    quick(project)?;
    protect(dest, project)?;
    let (clang, folder) = (common::clang()?, project.join("original"));
    std::fs::create_dir_all(&folder).map_err(at(&folder))?;
    let alone = made.is_none(); // otherwise the slow part was done before, together with other cards
    if let Some(said) = generate(dest, &mut data, &c, project, &clang, made)? {
        let left: IndexMap<String, String> = data["generated"][cid]["not_compared"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").into())).collect();
        if left.is_empty() || state(&status, cid) == "done" {
            return Ok(said);
        }
        // It could never be finished, so do not let anyone try.
        let names = left.keys().cloned().collect::<Vec<_>>().join(", ");
        let parts = divide(dest, cid, &left, why_not)?;
        if let Some((go_on, _)) = parts.iter().find(|x| !x.1) {
            let (those, them) = if left.len() > 1 { ("those stand", "them") } else { ("that one stands", "it") };
            return Ok(format!("This card is now {} cards: {}. The pipeline cannot compare {names} yet, so {those} apart and nobody has to port {them} now. The card {cid} is gone. Go on with {go_on}:\n{}", parts.len(), parts.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(", "),
                if alone { original(dest, go_on, project, &[], None)? } else { String::new() }));
        }
        block(dest, cid, &why_not(&left))?;
        return Ok(format!("This card is SET ASIDE. Do not port it and do not try it again: the pipeline cannot compare {names} yet, so it could never be done. It is on the list of cards that need a better pipeline. That is not your fault.\n{next}"));
    }
    let why = text(&data["why_manual"], cid).to_owned();
    if !from_rom && (c["language"] == "c" || c["language"].is_null()) && (file(&c).ends_with(".h") || file(&c).ends_with(".c")) && why.is_empty() { // its macros looked like functions, but the compiler found none
        if let Some(c) = data["cards"].as_array_mut().and_then(|all| all.iter_mut().find(|c| c["id"] == cid)) {
            c["kind"] = "types".into();
        }
        save_cards(dest, &data)?;
        if remove(&mut status, cid).is_some_and(|x| x.as_object().is_some_and(|x| !x.is_empty())) {
            save(dest, &status)?;
        }
        return Ok(format!("This card has no functions, so there is nothing to port. The pipeline writes its types and constants where a card needs them.\n{next}"));
    }
    if from_rom && !why.is_empty() { // the recorder tried it and says why not: an answer about this card, not a sign that something is broken
        block(dest, cid, &format!("{BETTER}: {why}"))?;
        return Ok(format!("This card is SET ASIDE. Do not port it: the pipeline cannot compare any of it yet ({why}).\n{next}"));
    }
    if file(&c).ends_with(".h") || from_rom {
        return Err(format!("The pipeline could not write the comparison for this card ({why})."));
    }
    let (root, name) = (PathBuf::from(text(&data, "root")), test_name(cid));
    let (obj, lib) = (folder.join(plain_name(file(&c)) + ".obj"), plain_name(file(&c)) + ".lib");
    let mut build = cmd![&clang];
    build.extend(listing::TARGET.map(OsString::from));
    build.extend(cmd!["-O1", "-w"]);
    build.extend(flags(&data));
    build.extend(cmd!["-c", root.join(file(&c)), "-o", &obj]);
    let p = leash::output(&build, &root, 300)?;
    if p.code == 0 { // as a library, only the test that calls the original gets it. An object file would go into every test.
        let done = leash::output(&cmd![clang.with_file_name("llvm-lib.exe"), "/NOLOGO", format!("/OUT:{}", folder.join(&lib).display()), &obj], &root, 60)?;
        if done.code != 0 {
            return Err(done.text);
        }
        std::fs::remove_file(&obj).map_err(at(&obj))?;
    }
    part(&mut data, "original")[cid] = if p.code == 0 { "ready" } else { "failed" }.into();
    save_cards(dest, &data)?;
    if p.code != 0 {
        if !why.is_empty() { // the plain build is only the second way, and has no prepare step: its errors would mislead
            return Ok(format!("The pipeline could not write the comparison for this card ({why}), and without its help the original does not compile. Block the card."));
        }
        return Ok(format!("The original does not compile on this PC:\n{}\nIf a generated header is missing, build the original project once, then try again. Options that the program's own build uses, such as -DNAME=1, can go after the project folder. They are remembered. Without this the card cannot be done.", p.errors()));
    }
    let build = project.join("build.rs");
    let was = if build.is_file() { any_text(&build)? } else { "fn main() {\n}\n".into() };
    if !was.contains(&lib) {
        re!(MAIN, r"fn main\(\)\s*\{");
        write_text(&build, &MAIN.replace(&was, |m: &regex::Captures| format!("{}\n    println!(\"cargo:rustc-link-arg-tests={{}}/original/{{}}\", env!(\"CARGO_MANIFEST_DIR\"), \"{lib}\");", &m[0])))?;
    }
    let test = project.join("tests").join(name.clone() + ".rs");
    if !test.is_file() {
        std::fs::create_dir_all(project.join("tests")).map_err(at(&test))?;
        let ((a, b), whole) = (span(&c), any_text(&root.join(file(&c)))?);
        let body = strip(&whole.split('\n').skip(a - 1).take((b + 1).saturating_sub(a)).collect::<Vec<_>>().join("\n"));
        let protos: Vec<String> = PROTO.captures_iter(&body).filter(|m| !m[1].strip_prefix("static").is_some_and(|x| !x.starts_with(|c: char| c.is_alphanumeric() || c == '_'))).map(|m| format!("//   {};", SPACES.replace_all(&m[1], " ").trim())).collect();
        write_text(&test, &COMPARE.replacen("PROTOTYPES", &protos.join("\n"), 1))?;
    }
    let first = if why.is_empty() { String::new() } else { format!("The pipeline could not write this test itself ({why}).\n") };
    Ok(format!("{first}The original is ready. Fill in the TODOs in {}\nThen: rom2rust work \"{}\" done {cid} -- cargo test --test {name}", test.display(), dest.display()))
}

// ---- Is it done? ----

/// True only for the comparison test, when it really calls every original function it declares.
fn compared(project: &Path, cid: &str, command: &str) -> Res<bool> {
    re!(OUTSIDE, r"extern\s+\S*\s*\{([^}]*)\}");
    re!(NAMED, r"\bfn\s+(\w+)");
    re!(PROTO, r"//   .*?\b(\w+)\(");
    re!(ASSERT, r"\bassert");
    let name = test_name(cid);
    let test = project.join("tests").join(name.clone() + ".rs");
    if !Regex::new(&format!(r"--test[ =]{name}\b")).unwrap().is_match(command) || !test.is_file() {
        return Ok(false);
    }
    let whole = any_text(&test)?;
    let code = strip(&whole);
    let declared: BTreeSet<&str> = OUTSIDE.captures_iter(&code).flat_map(|m| NAMED.captures_iter(m.get(1).unwrap().as_str()).map(|m| m.get(1).unwrap().as_str())).collect();
    if declared.is_empty() || !ASSERT.is_match(&code) {
        return Err("Not done: the comparison test does not declare the original functions and assert that results match.".into());
    }
    let wanted: BTreeSet<&str> = PROTO.captures_iter(&whole).map(|m| m.get(1).unwrap().as_str()).chain(declared.iter().copied()).collect();
    let lost: Vec<&str> = wanted.into_iter().filter(|x| !declared.contains(x) || Regex::new(&format!(r"\b{x}\b")).unwrap().find_iter(&code).count() < 2).collect();
    if lost.is_empty() { Ok(true) } else { Err(format!("Not done: the comparison test never calls the original {}", lost.join(", "))) }
}

/// The first real error. The end of a cargo log rarely says what went wrong.
pub fn why(output: &str) -> String {
    re!(TRACE, r"note: run with `RUST_BACKTRACE.*\n");
    re!(DIFFERS, r"(?m)^.* differs from the original");
    re!(ERROR, r"(?m)^error|panicked at");
    let output = TRACE.replace_all(output, "");
    if let Some(m) = DIFFERS.find(&output) { // with the panic message printed just before it
        let from = if head(&output[m.start()..], 2500).contains("The port panicked") {
            let last = output[..m.start()].rfind("panicked at").unwrap_or(output.len());
            output[..last].rfind("panicked at").unwrap_or(0)
        } else {
            m.start()
        };
        return head(&output[from..], 2200).into();
    }
    ERROR.find(&output).map_or_else(|| tail(&output, 900), |m| head(&output[m.start()..], 3000)).into()
}

/// What batch.rs has just found out for exactly this port, in one build with others.
pub struct Proof {
    pub port: String,
    pub results: Results,
}

fn word(name: &str) -> Regex {
    Regex::new(&format!(r"\b{name}\b")).unwrap()
}

/// Marks a card done only when a real check passes. `proof`: the results of exactly this check, which batch.rs has just done for several cards in one build.
pub fn finish(dest: &Path, cid: &str, command: &[String], cwd: Option<&Path>, values: Option<&Path>, proof: Option<&Proof>) -> Res<String> {
    re!(NOTES, r"(?s)/\*.*?\*/|//[^\n]*");
    re!(HEADS, r#"(?ms)^pub (?:unsafe extern "C-unwind" )?fn (?:r#)?(\w+)\(.*?^\}\n"#);
    re!(LEFT, r"\b(todo|unimplemented)!");
    re!(CARGO, r"\A(\S*[\\/])?cargo(\.exe)?\s+test\b");
    re!(ANYTHING, r"\A(\S*[\\/])?(rust-anything(\.exe)?|ra\.cmd)\s+(diff|gate)\b");
    re!(PLACE, r"--> src[\\/](port_\w+\.rs)");
    re!(PASSED, r"(\d+) passed");
    let _turn = Turn::take(dest)?;
    let (mut data, mut status) = load(dest)?;
    let c = card(&data, cid).cloned().ok_or_else(|| format!("No card called {cid}"))?;
    if carried(&data, &c) {
        return Err(format!("The pipeline does all data cards by itself: rom2rust work \"{}\" data RUST_PROJECT", dest.display()));
    }
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut cwd = cwd.map_or(here, PathBuf::from);
    let (missing, tried) = (strs(&c, "missing"), text(&data["original"], cid).to_owned());
    if command.is_empty() && matches!(tried.as_str(), "apk-planned" | "apk-verified") {
        drop(_turn);
        let res = crate::apk_verify::execute(dest, cid, None)?;
        return if res.status == "verified" {
            Ok(format!("Done ({}): {}", res.status, res.detail))
        } else {
            Err(format!("Not done ({}): {}", res.status, res.detail))
        };
    }
    if !missing.is_empty() && tried != "generated" { // otherwise the compiler worked out every value
        let first = |all: &[String]| all[..all.len().min(6)].join(", ");
        let Some(values) = values.filter(|p| p.is_file()) else {
            return Err(format!("Not done: this card uses values the source does not define ({}). Give the file that defines them with --values FILE, or block the card.", first(&missing)));
        };
        if common::inside(values, &cwd) {
            return Err("Not done: --values must be a file from the original program, not one in the Rust project.".into());
        }
        let whole = any_text(values)?;
        let known = all_words(&whole);
        let mut absent: Vec<String> = missing.into_iter().filter(|x| !known.contains(x.as_str())).collect();
        absent.sort();
        if !absent.is_empty() {
            return Err(format!("Not done: that file does not define {}", first(&absent)));
        }
    }
    let mut made = Some(data["generated"][cid].clone()).filter(|x| tried == "generated" && x.is_object());
    let (mut command, mut module) = (command.to_vec(), String::new());
    let (kept, own) = (dest.join(DATA).join("compare").join(cid), module_of(cid) + ".rs");
    let fresh = kept.join("stub.rs");
    if let Some(made) = &mut made {
        let original_there = |made: &Value| kept.join(test_name(cid) + if made["rom"] == true { ".rec" } else { ".dll" }).is_file();
        if made["kit"] != KIT || !original_there(made) { // made by an older pipeline that compared less, or not in the history
            original(dest, cid, Path::new(text(made, "project")), &[], None)?;
            (data, status) = load(dest)?;
            *made = data["generated"].get(cid).cloned().ok_or_else(|| format!("Not done: {cid} has no comparison any more."))?;
        }
        cwd = text(made, "project").into();
        restore(dest, cid, &cwd)?;
        command = ["cargo", "test", "--offline", "--test"].map(String::from).into();
        command.push(test_name(cid));
        let port = cwd.join("src").join(&own);
        module = fresh_constants(&port, &fresh)?;
        let code = NOTES.replace_all(&module, " ").into_owned();
        let stub = if fresh.is_file() { any_text(&fresh)? } else { String::new() };
        let heads: HashMap<&str, &str> = HEADS.captures_iter(&stub).map(|m| (m.get(1).unwrap().as_str(), m.get(0).unwrap().as_str())).collect();
        let has = |n: &str, code: &str, more: &str| Regex::new(&format!(r"{more}\bfn\s+(r#)?{n}\b")).unwrap().is_match(code);
        let (wanted, apart) = (strs(made, "compared"), made["not_compared"].as_object().map_or(vec![], |x| x.keys().cloned().collect::<Vec<_>>()));
        let gone: Vec<&String> = wanted.iter().filter(|n| heads.contains_key(n.as_str()) && !has(n, &code, r"\bpub\b[^\n;{]*")).collect();
        if !gone.is_empty() {
            let (new, other): (Vec<&String>, Vec<&String>) = gone.into_iter().partition(|n| !has(n, &code, "")); // an older port left them out
            if !new.is_empty() {
                let more: String = new.iter().map(|n| format!("\n{}", heads[n.as_str()])).collect();
                write_plain(&port, &(module + &more))?;
            }
            let first = if new.is_empty() { String::new() } else { format!(". Their empty stubs are now at the end of the file, fill them in: {}", new.iter().map(|x| x.as_str()).collect::<Vec<_>>().join(", ")) };
            let more: String = other.iter().map(|n| format!("\nChange the first line of {n} to: {}", heads[n.as_str()].split('\n').next().unwrap())).collect();
            return Err(format!("Not done: these functions of the original are compared too{first}{more}"));
        }
        let todo: Vec<&str> = wanted.iter().chain(&apart).filter(|n| LEFT.is_match(&body(&code, n))).map(|x| x.as_str()).collect(); // also in a branch that no test input reaches
        if !todo.is_empty() {
            return Err(format!("Not done: still to write: {}", todo.join(", ")));
        }
        if !apart.is_empty() {
            let absent: Vec<&str> = apart.iter().filter(|n| !has(n, &module, "")).map(|x| x.as_str()).collect();
            if !absent.is_empty() {
                return Err(format!("Not done: port these too, in the same file: {}", absent.join(", ")));
            }
            let left: Vec<String> = made["must"].as_object().into_iter().flatten().filter_map(|(f, names)| {
                let own = body(&code, f);
                let gone: Vec<&str> = names.as_array()?.iter().filter_map(|x| x.as_str()).filter(|n| !word(n).is_match(&own)).collect();
                (!gone.is_empty()).then(|| format!("{f} does not use {}", gone.join(", ")))
            }).collect();
            if !left.is_empty() {
                return Err(format!("Not done: these ports leave out something the original uses. A comment is not a port. {}", left.join("; ")));
            }
        }
    } else if command.is_empty() {
        return Err("Give the check that proves it, after --".into());
    }
    let (asked, tried) = (command.join(" ").to_lowercase(), data["original"].get(cid).and_then(|x| x.as_str()));
    let is_compared = made.is_some() || tried == Some("ready") && compared(&resolve(&cwd).map_err(at(&cwd))?, cid, &command.join(" "))?;
    if ["logic", "platform"].contains(&text(&c, "kind")) && from_c(&data, &c) && !is_compared && !asked.contains("rust-anything") && !asked.contains("ra.cmd") {
        if tried.is_none() {
            return Err(format!("Not done: tests you wrote yourself are not enough. First run: rom2rust original \"{}\" {cid} RUST_PROJECT", dest.display()));
        }
        if tried == Some("ready") {
            return Err(format!("Not done: compare with the original: cargo test --test {}", test_name(cid)));
        }
    }
    let (cargo, anything) = (CARGO.is_match(&asked), ANYTHING.is_match(&asked));
    if !cargo && !anything {
        return Err("Give the check that proves it: cargo test NAME, or rust-anything diff or gate.".into());
    }
    let check = command.join(" ");
    command[0] = common::which(&command[0]).map_or(command[0].clone(), |p| p.to_string_lossy().into_owned());
    let wanted = made.as_ref().map_or(vec![], |x| strs(x, "compared"));
    let (ok, mut said, wrong) = match (&made, proof) {
        (Some(_), Some(proof)) => {
            if proof.port != module || wanted.iter().any(|n| !proof.results.contains_key(n)) || proof.results.values().any(|x| !x.0) {
                return Err("Not done: this is not the port that was compared.".into());
            }
            (Some(true), proof.results.values().map(|x| x.1.as_str()).collect::<Vec<_>>().join("\n"), vec![])
        }
        (Some(_), None) => side_by_side(&command, &cwd, &wanted)?,
        _ => (None, String::new(), vec![]),
    };
    let mut ok = match ok {
        Some(ok) => ok,
        None => {
            let p = leash::output(&command.iter().map(OsString::from).collect::<Vec<_>>(), &cwd, 900)?;
            said = p.text;
            p.code == 0
        }
    };
    let phone = if ok && made.is_some() && proof.is_none() { android(&cwd)? } else { String::new() };
    if !phone.is_empty() {
        (ok, said) = (false, phone.clone());
    }
    if !ok {
        let why = why(&said);
        let mut note = String::new();
        if let Some(other) = PLACE.captures(&why).filter(|m| made.is_some() && m[1] != own) {
            note = format!("The port of ANOTHER card does not compile: src/{}. Every card shares one Rust project, so repair that file first. This card is not the problem.\n", &other[1]);
        }
        if !phone.is_empty() {
            note += "It matches the original on this PC, but does not compile for Android.\n";
        }
        if !wrong.is_empty() {
            note += &format!("{} of {} functions match. These do not yet: {}\n", wanted.len() - wrong.iter().filter(|n| wanted.contains(n)).count(), wanted.len(), wrong[..wrong.len().min(40)].join(", "));
        }
        let guessed = if made.is_some() { made_up(&kept, &module) } else { vec![] };
        if !guessed.is_empty() {
            note += &format!("These constants are not in the original's code for this card. Take them out, do not guess: {}. The ones the original uses are in {}\n", guessed[..guessed.len().min(30)].join(", "), fresh.display());
        }
        return Err(format!("Not done: the check failed. {note}First error:\n{why}{}", if made.is_some() { beside(&kept, &module, &wrong) } else { String::new() }));
    }
    let passed: u64 = PASSED.captures_iter(&said).filter_map(|m| m[1].parse::<u64>().ok()).sum();
    if cargo && passed == 0 {
        return Err("Not done: the check ran 0 tests.".into());
    }
    let before = status.get(cid).cloned().unwrap_or(json!({}));
    let apart: IndexMap<String, String> = made.iter().flat_map(|x| x["not_compared"].as_object().into_iter().flatten()).map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").into())).collect();
    let whole = anything || made.is_some() && apart.is_empty();
    let mut entry = json!({"state": if whole { "done" } else { "partial" }, "proven": whole, "check": check, "cwd": cwd.to_string_lossy(), "passed": if passed > 0 { json!(passed) } else { Value::Null }});
    if !whole {
        let why = if made.is_some() {
            format!("{} compared, not compared: {}", wanted.len(), apart.iter().map(|(k, v)| format!("{k} ({v})")).collect::<Vec<_>>().join("; "))
        } else if is_compared {
            "compared only by a test written by hand, which the pipeline cannot vouch for".into()
        } else {
            "only tests written by hand, nothing compared with the original".into()
        };
        entry["part"] = head(&why, 600).into();
    }
    let again = note(dest, cid, &entry, &before)?;
    let said_part = text(&entry, "part").to_owned();
    status[cid] = entry;
    save(dest, &status)?;
    if made.is_some() && !again {
        snapshot(dest, format!("{}: {cid}", if whole { "Done" } else { "Partly compared" }));
    }
    if !whole {
        return Ok(format!("NOT DONE: {cid}. The tests pass, but a card is done only when all of it was compared with the original.\n{said_part}\nIt is set aside. Go on with the next card.\n{}", progress(dest)?));
    }
    Ok(format!("Done: {cid}, all of it matches the original.\n{}{}", if again { "This card was done already. It does not count as a new card.\n" } else { "" }, progress(dest)?))
}

// ---- History ----

static TOGETHER: Mutex<Option<Vec<String>>> = Mutex::new(None);

/// Several cards that belong together get one snapshot, also when something goes wrong halfway: when this value ends.
pub struct OneSnapshot(PathBuf);

impl OneSnapshot {
    pub fn new(dest: &Path) -> OneSnapshot {
        *TOGETHER.lock().unwrap() = Some(vec![]);
        OneSnapshot(dest.into())
    }
}

impl Drop for OneSnapshot {
    fn drop(&mut self) {
        let said = TOGETHER.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        match &said[..] {
            [] => {}
            [one] => snapshot(&self.0, one.clone()),
            _ => snapshot(&self.0, format!("{} cards\n\n{}", said.len(), said.join("\n"))),
        }
    }
}

/// A history that fails must not undo a finished card.
pub fn snapshot(dest: &Path, message: String) {
    if let Some(all) = TOGETHER.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        return all.push(message);
    }
    if let Err(e) = history::snapshot(dest, &message) {
        eprintln!("The snapshot was not made: {e}");
    }
}

// ---- Building and comparing ----

/// Settings that change nothing in what the tests compare, but save most of the time of each build.
fn quick(project: &Path) -> Res<()> {
    let file = project.join("Cargo.toml");
    let was = any_text(&file)?;
    let mut now = was.clone();
    let here = was.split("[profile.test]").nth(1).unwrap_or("").split("\n[").next().unwrap_or("").to_owned();
    for (name, line) in [("debug", "debug = \"line-tables-only\"  # enough to name the line of a mistake, with a smaller and faster build"), ("lto", "lto = \"off\"  # otherwise every build improves small functions across all files again")] {
        if !Regex::new(&format!("(?m)^{name} *=")).unwrap().is_match(&here) {
            now = now.replace("[profile.test]\n", &format!("[profile.test]\n{line}\n"));
        }
    }
    if !now.contains("[profile.release]") {
        now = format!("{}\n\n[profile.release]\ncodegen-units = 256  # a whole game in 16 large parts can crash the compiler\n", now.trim_end_matches('\n'));
    }
    if !now.contains("[lints") {
        now = format!("{}\n\n# The ported code does these on purpose, and thousands of warnings take longer than the rest of a build.\n[lints.rust]\nunknown_lints = \"allow\"\nfunction_casts_as_integer = \"allow\"\nnon_upper_case_globals = \"allow\"\nunused_comparisons = \"allow\"\n", now.trim_end_matches('\n'));
    }
    if now == was { Ok(()) } else { write_plain(&file, &now) }
}

fn run(exe: impl Into<OsString>, args: &[OsString], folder: &Path, seconds: u64) -> Res<leash::Done> {
    let mut all = vec![exe.into()];
    all.extend_from_slice(args);
    leash::apart(&all, folder, seconds)
}

/// What stops this project from compiling for Android phones, or nothing. The comparison itself runs on this PC, where some types differ.
pub fn android(project: &Path) -> Res<String> {
    re!(OWN, r"(?m)^\s*--> src[\\/]");
    const TARGET: &str = "aarch64-linux-android";
    let root = run("rustc", &cmd!["--print", "sysroot"], project, 60)?;
    if !Path::new(String::from_utf8_lossy(&root.out).trim()).join("lib").join("rustlib").join(TARGET).is_dir() {
        return Ok(String::new());
    }
    let p = run("cargo", &cmd!["check", "--offline", "--lib", "--target", TARGET, "--target-dir", project.join("target").join("phone")], project, crate::batch::SLOWEST)?; // a folder of its own: it runs next to the normal build
    let said = String::from_utf8_lossy(&p.err).replace("\r\n", "\n");
    Ok(if p.code != 0 && OWN.is_match(&said) { said } else { String::new() })
}

/// The port's text. Constants that the pipeline wrote get their present value: the original or its options may have changed since.
pub fn fresh_constants(port: &Path, stub: &Path) -> Res<String> {
    re!(ROW, r"(?m)^const (\w+): (\w+) = (.+);$");
    re!(LINE, r"(?m)^const (\w+): .*;\n");
    const MARK: &str = "// Constants of the original, worked out by the compiler. Do not change them.\n";
    let was = any_text(port)?;
    if !stub.is_file() {
        return Ok(was);
    }
    let stub = any_text(stub)?;
    let now: IndexMap<&str, (&str, &str)> = ROW.captures_iter(&stub).map(|m| { let g = |i| m.get(i).unwrap().as_str(); (g(1), (g(0), g(3))) }).collect();
    let have: HashSet<&str> = ROW.captures_iter(&was).map(|m| m.get(1).unwrap().as_str()).collect();
    let new = ROW.replace_all(&was, |m: &regex::Captures| format!("const {}: {} = {};", &m[1], &m[2], now.get(&m[1]).map_or(&m[3], |x| x.1))); // the port may have chosen a narrower type
    let mut twice: HashSet<String> = HashSet::new();
    let mut new = LINE.replace_all(&new, |m: &regex::Captures| if now.contains_key(&m[1]) && !twice.insert(m[1].into()) { String::new() } else { m[0].into() }).into_owned(); // the first one stays
    if new.contains(MARK) {
        let more: Vec<&str> = now.iter().filter(|(n, _)| !have.contains(*n) && word(n).is_match(&new)).map(|x| x.1.0).collect();
        if !more.is_empty() {
            new = new.replacen(MARK, &format!("{MARK}{}\n", more.join("\n")), 1);
        }
    }
    if new != was {
        write_plain(port, &new)?;
    }
    Ok(new)
}

/// The original C and the port of the first wrong functions, so that nobody has to go and look for them.
fn beside(kept: &Path, code: &str, wrong: &[String]) -> String {
    let Ok(c) = read_json(&kept.join("code.json")) else { return String::new() };
    let (mut out, mut room) = (vec![], 6000);
    for name in wrong {
        let own = Regex::new(&format!(r"(?ms)^[^\n/]*\bfn\s+(?:r#)?{}\b(?:[^\n]*\}}[ \t]*$|.*?^\}})", regex::escape(name))).unwrap();
        let (Some(row), Some(body)) = (c[name].as_array(), own.find(code)) else { continue };
        let (line, theirs) = (row[0].as_u64().unwrap_or(0), row[1].as_str().unwrap_or(""));
        let size = (theirs.chars().count() + body.as_str().chars().count()) as i64;
        if !out.is_empty() && size > room {
            continue;
        }
        room -= size;
        let place = if row.len() > 2 { format!("decompiled C, address {line:08x}") } else { format!("original C, line {line}") };
        out.push(format!("--- {name}: the {place} ---\n{}\n--- {name}: your port ---\n{}", head(theirs, 5000), head(body.as_str(), 5000)));
        if room < 0 || out.len() == 4 {
            break;
        }
    }
    if out.is_empty() { String::new() } else { format!("\n{}\nTranslate that C again, line by line. Do not calculate from the test's numbers.\n", out.join("\n")) }
}

/// Constants with a number that the original's code does not have.
fn made_up(kept: &Path, code: &str) -> Vec<String> {
    re!(NUMBER, r"(?m)^const ([A-Z][A-Z0-9]*_\w+): \w+ = -?(?:0x)?[0-9a-fA-F_]+;");
    let (Ok(stub), Ok(theirs)) = (any_text(&kept.join("stub.rs")), any_text(&kept.join("code.json"))) else { return vec![] };
    let whole = stub + &theirs;
    let real = all_words(&whole);
    NUMBER.captures_iter(code).map(|m| m[1].to_owned()).filter(|x| !real.contains(x.as_str())).collect()
}

/// What cargo wrote about a build: one JSON value on each line.
pub fn messages(out: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(out).lines().filter(|x| x.starts_with('{')).filter_map(|x| serde_json::from_str(x).ok()).collect()
}

/// The tests in this program. A busy PC sometimes fails to start one: without this, an empty list would look as if nothing is wrong.
fn names_in(exe: &str, cwd: &Path) -> Res<Vec<String>> {
    let mut code = 0;
    for wait in [500, 2000, 5000, 0] {
        let p = run(exe, &cmd!["--list"], cwd, 60)?;
        if p.code == 0 {
            return Ok(String::from_utf8_lossy(&p.out).lines().filter_map(|x| x.strip_suffix(": test")).map(str::to_owned).collect());
        }
        code = p.code;
        std::thread::sleep(Duration::from_millis(wait));
    }
    Err(format!("The test program {} does not start: error {code:#x}.", file_name(Path::new(exe))))
}

/// How many functions are compared at the same time. Each is one busy thread and little memory; a part of the processor stays free. busy: the next cards are being prepared too.
fn at_once(busy: bool) -> usize {
    (crate::cards::threads() * if busy { 3 } else { 5 } / 8).max(4)
}

/// Runs each function of these test programs in its own process, several at a time. For each test, what its functions said.
pub fn compare_all(tests: &IndexMap<String, String>, cwd: &Path, busy: bool) -> Res<IndexMap<String, Results>> {
    let mut names: IndexMap<&str, Vec<String>> = IndexMap::new(); // a program can hold the tests of many cards: `card::Function`
    for exe in tests.values() {
        if !names.contains_key(exe.as_str()) {
            names.insert(exe, names_in(exe, cwd)?);
        }
    }
    let every: Vec<(&String, &String, &String)> = tests.iter().flat_map(|(t, exe)| names[exe.as_str()].iter().filter(move |n| !n.contains("::") || n.starts_with(&format!("{t}::"))).map(move |n| (t, exe, n))).collect();
    let (done, beside) = (AtomicUsize::new(0), BESIDE.get());
    let got = compare::each(at_once(busy), every.len(), |i| {
        let (t, exe, name) = every[i];
        let said = match Program::new(exe).args(["--exact", name]).folder(cwd).out(Out::Together).at_most(Duration::from_secs(600)).run() {
            Ok(q) => {
                let text = String::from_utf8_lossy(&q.out).replace("\r\n", "\n").replace(&format!("{t}::"), "");
                (q.code == 0 && text.contains("1 passed"), text)
            }
            Err(Problem::TooSlow) => (false, format!("{name} differs from the original.\nThe port did not finish within ten minutes.")),
            Err(e) => (false, format!("{name} could not be started: {e}")),
        };
        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
        if !beside {
            Now::at("Comparing every function", n as f64 / every.len() as f64);
        }
        said
    });
    let mut found: IndexMap<String, Results> = tests.keys().map(|t| (t.clone(), Results::new())).collect();
    for ((t, _, name), got) in every.into_iter().zip(got) {
        let name = name.strip_prefix(&format!("{t}::")).unwrap_or(name);
        found[t].insert(name.strip_prefix("r#").unwrap_or(name).into(), got);
    }
    Ok(found)
}

/// Do they all match, the output, and the functions that differ. Each function runs in its own process, several at a time. Nothing when that is not possible.
fn side_by_side(command: &[String], cwd: &Path, names: &[String]) -> Res<(Option<bool>, String, Vec<String>)> {
    let mut args: Vec<OsString> = command[1..].iter().map(OsString::from).collect();
    args.extend(cmd!["--no-run", "--message-format=json"]);
    let (p, test) = (run(&command[0], &args, cwd, 900)?, command.last().unwrap());
    let built = messages(&p.out);
    if p.code != 0 {
        let errors: String = built.iter().filter(|x| x["reason"] == "compiler-message" && x["message"]["level"] == "error").filter_map(|x| x["message"]["rendered"].as_str()).collect();
        return Ok((Some(false), if errors.is_empty() { String::from_utf8_lossy(&p.err).into_owned() } else { errors }, vec![]));
    }
    let Some(exe) = built.iter().find(|x| x["target"]["name"] == test.as_str() && x["executable"].is_string()).and_then(|x| x["executable"].as_str()) else { return Ok((None, String::new(), vec![])) };
    let results = compare_all(&IndexMap::from([(test.clone(), exe.to_owned())]), cwd, false)?.swap_remove(test).unwrap_or_default();
    if names.iter().any(|n| !results.contains_key(n)) {
        return Ok((None, String::new(), vec![]));
    }
    let wrong: Vec<String> = results.iter().filter(|x| !x.1.0).map(|x| x.0.clone()).collect();
    let said = match wrong.first() { Some(n) => results[n].1.clone(), None => results.values().map(|x| x.1.as_str()).collect::<Vec<_>>().join("\n") };
    Ok((Some(wrong.is_empty()), said, wrong))
}

/// The text of one Rust function, with the helpers in the same file that it calls.
pub fn body(code: &str, name: &str) -> String {
    re!(FN, r"\bfn\s+(?:r#)?(\w+)");
    re!(NEXT, r"\n[^\n]*\bfn\s");
    let (mut parts, mut at): (HashMap<&str, &str>, usize) = (HashMap::new(), 0);
    while let Some(m) = FN.captures_at(code, at) {
        let whole = m.get(0).unwrap();
        at = NEXT.find_at(code, whole.end()).map_or(code.len(), |x| x.start());
        parts.insert(m.get(1).unwrap().as_str(), &code[whole.start()..at]);
    }
    let (mut seen, mut queue): (Vec<&str>, Vec<&str>) = (vec![], vec![name]);
    while let Some(n) = queue.pop() {
        if let Some((n, own)) = parts.get_key_value(n).filter(|_| !seen.contains(&n)) {
            seen.push(n);
            queue.extend(all_words(own).into_iter().filter(|w| parts.contains_key(w)));
        }
    }
    seen.iter().map(|n| parts[n]).collect::<Vec<_>>().join("\n")
}

// ---- What cannot be done now ----

fn why_not(left: &IndexMap<String, String>) -> String {
    format!("{BETTER}: {} function(s) cannot be compared yet: {}", left.len(), left.iter().map(|(k, v)| format!("{k} ({v})")).collect::<Vec<_>>().join("; "))
}

/// Sets apart only the functions that cannot be compared, and keeps the rest of the card. The new cards, true for those that are set apart.
fn divide(dest: &Path, cid: &str, left: &IndexMap<String, String>, reason: fn(&IndexMap<String, String>) -> String) -> Res<Vec<(String, bool)>> {
    let (mut data, mut status) = load(dest)?;
    let parts = cut(&mut data, cid, &left.keys().map(|x| x.as_str()).collect::<Vec<_>>())?;
    if parts.is_empty() {
        return Ok(parts);
    }
    if let Some(project) = data["generated"][cid]["project"].as_str().map(PathBuf::from) {
        set_aside(dest, &mut data, cid, &project)?;
    }
    if data.get("why_manual").is_some() {
        remove(&mut data["why_manual"], cid);
    }
    remove(&mut status, cid);
    for (new, _) in parts.iter().filter(|x| x.1) {
        let names = card(&data, new).map_or(vec![], |c| strs(c, "defines"));
        blocked(&data, &mut status, new, &reason(&left.iter().filter(|(k, _)| names.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect()));
        note(dest, new, &status[new], &json!({}))?;
    }
    save_cards(dest, &data)?;
    save(dest, &status)?;
    let _ = std::fs::remove_dir_all(dest.join(DATA).join("compare").join(cid));
    Ok(parts)
}

/// A card with functions that match and functions that do not: only the second kind is set aside, with this reason. The first kind is open again, so the port gets it.
/// The new cards, true for those that are set aside. None when the card stays as it is.
pub fn keep_right(dest: &Path, cid: &str, wrong: &IndexMap<String, String>, reason: fn(&IndexMap<String, String>) -> String) -> Res<Vec<(String, bool)>> {
    let _turn = Turn::take(dest)?;
    let (data, status) = load(dest)?;
    if wrong.is_empty() || state(&status, cid) == "done" || !card(&data, cid).is_some_and(|c| rom_calls::from_rom(&data, c)) {
        return Ok(vec![]);
    }
    let parts = divide(dest, cid, wrong, reason)?;
    if !parts.is_empty() {
        snapshot(dest, format!("Cut: {cid}"));
    }
    Ok(parts)
}

fn blocked(data: &Value, status: &mut Value, cid: &str, reason: &str) {
    let mut entry = json!({"state": "blocked", "reason": head(reason.trim(), 300)});
    if reason.starts_with(BETTER) {
        entry["kit"] = KIT.into();
    } else if [STUCK, WAITING, REST].iter().any(|x| reason.starts_with(x)) {
        entry["ask"] = ASK.into();
    }
    entry["recorder"] = rom_calls::recorder(data).into();
    status[cid] = entry;
}

pub fn block(dest: &Path, cid: &str, reason: &str) -> Res<String> {
    let _turn = Turn::take(dest)?;
    let (mut data, mut status) = load(dest)?;
    if card(&data, cid).is_none() || reason.trim().is_empty() {
        return Err("Give a card id and a reason.".into());
    }
    let before = status.get(cid).cloned().unwrap_or(json!({}));
    if before["state"] == "done" {
        return Err(format!("{cid} is done already. Go on with the next card."));
    }
    blocked(&data, &mut status, cid, reason);
    if let Some(project) = data["generated"][cid]["project"].as_str().map(PathBuf::from) {
        set_aside(dest, &mut data, cid, &project)?;
    }
    note(dest, cid, &status[cid], &before)?;
    save(dest, &status)?;
    snapshot(dest, format!("Blocked: {cid}"));
    Ok(format!("Blocked: {cid}\n{}", progress(dest)?))
}

/// Takes an unfinished port out of the Rust project, so that it cannot stop the other cards. The text is kept.
fn set_aside(dest: &Path, data: &mut Value, cid: &str, project: &Path) -> Res<()> {
    if retire(dest, data, cid, project)? {
        rom_calls::write_calls(data, project)?;
    }
    save_cards(dest, data)
}

pub(crate) fn retire(dest: &Path, data: &mut Value, cid: &str, project: &Path) -> Res<bool> {
    let (module, name, lib, away) = (module_of(cid), test_name(cid), project.join("src").join("lib.rs"), dest.join(DATA).join("aside"));
    let made = remove(&mut data["generated"], cid).unwrap_or_default();
    if data.get("original").is_some() {
        remove(&mut data["original"], cid);
    }
    std::fs::create_dir_all(&away).map_err(at(&away))?;
    let port = project.join("src").join(module.clone() + ".rs");
    if port.is_file() {
        let to = away.join(file_name(&port));
        std::fs::rename(&port, &to).or_else(|_| std::fs::copy(&port, &to).and_then(|_| std::fs::remove_file(&port))).map_err(at(&port))?;
    }
    for file in [project.join("tests").join(name.clone() + ".rs"), project.join("original").join(name + ".dll")] {
        if file.is_file() {
            kit::free(&file);
            let _ = std::fs::remove_file(&file);
        }
    }
    if lib.is_file() {
        let was = any_text(&lib)?;
        write_plain(&lib, &Regex::new(&format!(r"(?m)^\s*pub mod {module};\n")).unwrap().replace_all(&was, ""))?;
    }
    let calls = project.join("src").join("c_calls.rs");
    if calls.is_file() {
        stubs::part_ports(&calls, &module, &exports(&made))?;
    }
    Ok(made["rom"] == true)
}

/// rom2rust work FOLDER ...
pub fn work(args: &[String]) -> Res<String> {
    const USAGE: &str = "work FOLDER [show ID | done ID -- CHECK | block ID REASON | report | aside | again [ID ...] | changed | map]";
    let [dest, rest @ ..] = args else { return Err("work FOLDER [show ID | done ID -- CHECK | block ID REASON | data RUST_PROJECT | report | aside | again | changed | map]".into()) };
    let dest = &common::resolve_new(Path::new(dest)).unwrap_or_else(|_| plain(Path::new(dest)));
    let words: Vec<&str> = rest.iter().map(|x| x.as_str()).collect();
    match &words[..] {
        [] => Ok(format!("{}\n\n{}", progress(dest)?, crate::cards::show(dest, None)?)),
        ["next"] => crate::cards::show(dest, None),
        ["report"] => crate::cards::report(dest),
        ["aside"] => crate::cards::aside(dest),
        ["again"] => crate::cards::again(dest),
        ["again", ids @ ..] => crate::cards::again_selected(dest, ids),
        ["changed"] => Ok([crate::cards::changed(dest)?, crate::cards::new_rules(dest)?].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("\n")),
        ["map", "--frames", csv] => crate::runner_cpp::progress::import_frames(dest, Path::new(csv)),
        ["map"] => Ok(format!("Open this page, it updates itself: {}", crate::cards::draw_map(dest)?.display())),
        ["show", cid] => crate::cards::show(dest, Some(cid)),
        ["verify", cid] => {
            let res = crate::apk_verify::execute(dest, cid, None)?;
            if res.status == "verified" { Ok(format!("Verified: {}", res.detail)) } else { Err(format!("Not verified ({}): {}", res.status, res.detail)) }
        }
        ["verify", cid, project] => {
            let res = crate::apk_verify::execute(dest, cid, Some(Path::new(project)))?;
            if res.status == "verified" { Ok(format!("Verified: {}", res.detail)) } else { Err(format!("Not verified ({}): {}", res.status, res.detail)) }
        }
        ["done", cid, ..] => {
            let mut check = &rest[2..];
            let mut values = None;
            if check.len() > 2 && check[0] == "--values" {
                (values, check) = (Some(Path::new(&check[1])), &check[2..]);
            }
            finish(dest, cid, if check.first().is_some_and(|x| x == "--") { &check[1..] } else { check }, None, values, None)
        }
        ["data", project, ..] => carry(dest, Path::new(project), &rest[2..]),
        ["block", cid, _, ..] => block(dest, cid, &words[2..].join(" ")),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_unit_uses_its_own_local_build_headers() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let headers = root.join("src");
        std::fs::create_dir(&headers).unwrap();
        let db = root.join("compile_commands.json");
        let unit = json!({"directory":root, "file":"code.c", "arguments":["cc", "-Isrc", "-DNO_TESTS", "code.c"]});
        std::fs::write(&db, json!([unit]).to_string()).unwrap();
        let data = json!({"root":root, "cmake_compile_commands":db});
        let args = comparison_flags(&data, "code.c");
        assert!(args.iter().any(|a| a == headers.as_os_str()));
        assert!(!args.iter().any(|a| a == "-DNO_TESTS"));
        assert_eq!(comparison_flags(&data, "other.c"), flags(&data));
    }

    #[test]
    fn constants_follow_the_original_but_keep_the_type_of_the_port() {
        let t = tempfile::tempdir().unwrap();
        let (port, stub) = (t.path().join("port.rs"), t.path().join("stub.rs"));
        let head = "// Constants of the original, worked out by the compiler. Do not change them.\n";
        std::fs::write(&port, format!("{head}const SIZE: u8 = 16;\nfn f() {{ SIZE + NEW }}\n")).unwrap();
        std::fs::write(&stub, format!("{head}const SIZE: i32 = 32;\nconst NEW: i32 = 4;\nconst UNUSED: i32 = 5;\n")).unwrap();
        assert_eq!(fresh_constants(&port, &stub).unwrap(), format!("{head}const NEW: i32 = 4;\nconst SIZE: u8 = 32;\nfn f() {{ SIZE + NEW }}\n"));
    }

    /// A test program that Windows cannot start is an error, never "nothing is wrong".
    #[test]
    fn a_card_keeps_what_matches_and_only_the_rest_is_set_aside() {
        let t = tempfile::tempdir().unwrap();
        let (root, dest) = (t.path().join("recovered"), t.path().join("cards"));
        std::fs::create_dir_all(dest.join(DATA)).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("memory.tsv"), "").unwrap();
        std::fs::write(root.join("a.c"), "int One(int a)\n{\n  return a + 1;\n}\n\nint Two(int a)\n{\n  return a + 2;\n}\n\nint Three(int a)\n{\n  return One(a) + 3;\n}\n").unwrap();
        let cards = crate::split::make_cards(&root, 4000, true).unwrap();
        let cid = cards.iter().find(|c| strs(c, "defines").len() == 3).map(|c| id(c).to_owned()).unwrap();
        let start = |source: &str| {
            save_cards(&dest, &json!({"root": root, "source": source, "budget": 4000, "cards": cards})).unwrap();
            save(&dest, &json!({})).unwrap();
        };
        let reason: fn(&IndexMap<String, String>) -> String = |left| format!("{REST} ({})", left.keys().cloned().collect::<Vec<_>>().join("; "));
        let wrong = |names: &[&str]| names.iter().map(|n| (n.to_string(), "return value".to_owned())).collect::<IndexMap<_, _>>();
        start("game.gba");
        for none in [&[][..], &["One", "Two", "Three"]] {
            assert!(keep_right(&dest, &cid, &wrong(none), reason).unwrap().is_empty(), "{none:?}"); // nothing to tell apart
        }
        let parts = keep_right(&dest, &cid, &wrong(&["Two"]), reason).unwrap();
        assert_eq!(parts.iter().map(|x| x.1).collect::<Vec<_>>(), [false, true, false]);
        let (data, status) = load(&dest).unwrap();
        assert!(card(&data, &cid).is_none());
        let of = |n: usize| (strs(card(&data, &parts[n].0).unwrap(), "defines").join(" "), state(&status, &parts[n].0).to_owned());
        assert_eq!((of(1).0.as_str(), of(1).1.as_str()), ("Two", "blocked"));
        assert_eq!(text(&status[&parts[1].0], "reason"), format!("{REST} (Two)"));
        assert!([0, 2].iter().all(|n| of(*n).1 != "blocked" && of(*n).1 != "done"), "{status}");
        start("game.c"); // cards from C source stay whole
        assert!(keep_right(&dest, &cid, &wrong(&["Two"]), reason).unwrap().is_empty());
    }

    #[test]
    fn a_program_that_does_not_start() {
        let t = tempfile::tempdir().unwrap();
        let made = |name: &str, first: &str| {
            let (source, program) = (t.path().join(format!("{name}.rs")), t.path().join(format!("{name}.exe")));
            std::fs::write(&source, format!("fn main() {{ if {first} {{ std::process::exit(0xC0000142u32 as i32); }} println!(\"Low: test\\nHigh: test\\n\\n2 tests, 0 benchmarks\"); }}")).unwrap();
            assert_eq!(run("rustc", &cmd![&source, "-o", &program], t.path(), 60).unwrap().code, 0);
            program.to_string_lossy().into_owned()
        };
        assert_eq!(names_in(&made("busy", "std::fs::create_dir(\"was here\").is_ok()"), t.path()).unwrap(), ["Low", "High"]);
        let never = [("t".to_owned(), made("never", "true"))].into_iter().collect();
        assert!(compare_all(&never, t.path(), false).err().unwrap().contains("does not start"));
    }
}
