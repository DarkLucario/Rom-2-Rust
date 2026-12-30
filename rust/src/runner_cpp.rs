//! Batch runner for C++ emulator/source projects (`rom2rust run` / `rom2rust convert`).
//! Uses `compile_commands.json` flags, `ast::prune_system_headers`, `cpp_boundaries`, and `draft_cpp`.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::cards::{DATA, load, save, text, write_whole};
use crate::common::{Res, clang_pp, ending, write_text};
use crate::cpp_boundaries::{self, Boundary};
use crate::{ast, cmake_graph, compare_cpp, draft_cpp, listing};

mod cache;
mod headers;
mod verify;
use crate::{
    batch,
    leash::{self, Out, Program},
};
use std::ffi::OsString;
use std::time::Duration;

const GIB: usize = 1 << 30;
const SLOT: usize = 3 * GIB;

#[derive(serde::Serialize, serde::Deserialize)]
struct Draft {
    android_ast: bool,
    checks: Vec<verify::Check>,
    items: usize,
    deferred: Vec<(String, String)>,
    funcs: usize,
    code: String,
    hit: bool,
    headers: Vec<Header>,
}

/// What a unit showed about one of the headers it includes.
#[derive(serde::Serialize, serde::Deserialize)]
struct Header {
    rel: String,
    checks: Vec<verify::Check>,
    unchecked: bool,
    /// Another file may use its templates in ways that this one does not.
    templates: bool,
    items: usize,
    deferred: Vec<(String, String)>,
    funcs: usize,
    code: String,
}

/// What a worker has to draft. In a file, since a command line is too short for it.
#[derive(serde::Serialize, serde::Deserialize)]
struct Job {
    main: bool,
    headers: Vec<String>,
}

/// Comparing header functions compiles the whole unit each time. The worker must
/// still finish, so after this long the rest is drafted without a comparison.
const CHECKING: Duration = Duration::from_secs(150);

/// A path the way `draft_cpp::in_target` compares it.
fn spelled(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// Invoked only in a child process. No status or port writes in workers.
pub fn worker(args: &[OsString]) -> Res<()> {
    let [clang, source, root, scratch, cache_dir, job, flags @ ..] = args else {
        return Err("missing C++ worker arguments".into());
    };
    let source = Path::new(source);
    let root = Path::new(root);
    let result = (|| -> Res<Draft> {
        let job: Job = serde_json::from_slice(&fs::read(job).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let load = |args: &[OsString]| cache::listing(Path::new(clang),args,source,root,
            Path::new(scratch),Path::new(cache_dir));
        let mut android_ast = false;
        let (raw, hit) = match load(flags) {
            Err(e) if e.contains("Unsupported configuration") && flags.iter().any(|v|v=="--target=x86_64-pc-windows-msvc") => {
                // Use the NDK's actual target and libc++ for analysis. This
                // must never serve as an oracle for a Windows executable.
                android_ast=true;
                load(&android_flags(flags)).map_err(|other|format!("Android AST after host configuration rejection: {other}"))?
            }
            result => result?,
        };
        let arena = bumpalo::Bump::new();
        let tree = ast::read_filtered(&raw, &arena, Some(root))?;
        let (pruned, _) = ast::prune_system_headers(tree, root, &arena);
        let known = draft_cpp::index(pruned);
        let mut draft = Draft { android_ast, checks: vec![], items: 0, deferred: vec![], funcs: 0, code: String::new(), hit, headers: vec![] };
        if job.main {
            let want = spelled(source);
            let report = draft_cpp::draft_indexed(pruned, &want, known.fork());
            if !android_ast {
                draft.checks = verify::verify(pruned, source, &want, Path::new(clang), flags, &report.rust_code);
            }
            draft.funcs = compare_cpp::discover_cpp_funcs(pruned, source).0.len();
            draft.items = report.drafted_items.len();
            draft.deferred = report.deferred;
            draft.code = report.rust_code;
        }
        let began = std::time::Instant::now();
        for (rel, file) in header_files(pruned, root, &job.headers) {
            let want = spelled(Path::new(file));
            let report = draft_cpp::draft_indexed(pruned, &want, known.fork());
            let unchecked = android_ast || began.elapsed() > CHECKING;
            let checks = if unchecked {vec![]} else {verify::verify(pruned, source, &want, Path::new(clang), flags, &report.rust_code)};
            draft.headers.push(Header {
                rel,
                checks,
                unchecked,
                templates: ast::walk(pruned).any(|n| n.loc.file == file && matches!(n.kind, "ClassTemplateDecl" | "FunctionTemplateDecl")),
                items: report.drafted_items.len(),
                deferred: report.deferred,
                funcs: compare_cpp::discover_cpp_funcs(pruned, Path::new(file)).0.len(),
                code: report.rust_code,
            });
        }
        Ok(draft)
    })();
    serde_json::to_writer(std::io::stdout().lock(), &result).map_err(|e| e.to_string())
}

/// The wanted headers that are really in this tree, with Clang's own spelling.
fn header_files<'a>(tree: ast::N<'a>, root: &Path, wanted: &[String]) -> Vec<(String, &'a str)> {
    let base = headers::norm(&root.to_string_lossy());
    let wanted: BTreeMap<String, &String> = wanted.iter().map(|rel| (format!("{base}/{}", headers::norm(rel)), rel)).collect();
    let mut seen = BTreeSet::new();
    let mut found = BTreeMap::new();
    for n in ast::walk(tree) {
        if !n.loc.file.is_empty() && seen.insert(n.loc.file)
            && let Some(rel) = wanted.get(&headers::norm(n.loc.file)) {
            found.entry((*rel).clone()).or_insert(n.loc.file);
        }
    }
    found.into_iter().collect()
}

fn android_flags(flags:&[OsString])->Vec<OsString> {
    let mut out=crate::cmd!["--target=x86_64-linux-android26","-w"];
    let mut args=flags.iter().skip_while(|x| *x!="-w").skip(1);
    while let Some(arg)=args.next(){
        let s=arg.to_string_lossy();
        if s=="-isystem" || s=="-include" {
            if let Some(path)=args.next(){
                let norm=path.to_string_lossy().replace('\\',"/").to_lowercase();
                if !norm.contains("/microsoft visual studio/") && !norm.contains("/windows kits/")
                    && !norm.ends_with("/cmake_pch.hxx") {
                    out.extend([arg.clone(),path.clone()]);
                }
            }
        } else if let Some(def)=s.strip_prefix("-D") {
            if !matches!(def.split('=').next().unwrap_or(""),"WIN32"|"_WIN32"|"WIN64"|"_WIN64"|"WIN32_LEAN_AND_MEAN"|"WINVER"|"_WIN32_WINNT"|"UNICODE"|"_UNICODE"|"_WINDOWS"|"NOMINMAX") {
                out.push(arg.clone());
            }
        } else {out.push(arg.clone())}
    }
    out
}

struct Unit {
    rel: String,
    cids: Vec<String>,
    flags: Vec<OsString>,
    /// False when the file itself is finished and only its headers are wanted.
    main: bool,
    headers: Vec<String>,
}

/// Every configured unit of the project itself, by normalized path, and the headers it can reach.
fn reachable(data: &Value, graph: &cmake_graph::CmakeGraph, root: &Path) -> (BTreeMap<String, String>, BTreeMap<String, BTreeSet<String>>) {
    let of = |exts: &[&str]| -> BTreeSet<String> {
        crate::cards::cards(data).iter().map(|c| text(c, "file").to_owned())
            .filter(|f| exts.contains(&ending(Path::new(f)).as_str()) && cpp_boundaries::classify_path(&root.join(f)) == Boundary::Translate)
            .collect()
    };
    let mut includes = headers::Includes::new(root, of(&headers::EXTS).into_iter(), |rel| {
        fs::read(root.join(rel)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
    });
    let (mut names, mut reach) = (BTreeMap::new(), BTreeMap::new());
    for rel in of(&CPP_TU_EXTS) {
        if let Some(cfg) = graph.find_unit_for_file(&root.join(&rel), root) {
            reach.insert(headers::norm(&rel), includes.reached(&rel, cfg));
            names.insert(headers::norm(&rel), rel);
        }
    }
    (names, reach)
}

/// Diagnose one configured unit with the same bounded worker as convert.
pub fn check_unit(work: &Path, file: &Path) -> Res<String> {
    let (data, _) = load(work)?;
    let root = PathBuf::from(text(&data, "root"));
    let cc = PathBuf::from(text(&data, "cmake_compile_commands"));
    let graph = cmake_graph::parse_compile_commands(&cc, cc.parent().unwrap_or(work), &root)?;
    let source = root.join(file).canonicalize().map_err(|e| e.to_string())?;
    let base = root.canonicalize().map_err(|e| e.to_string())?;
    let rel = source.strip_prefix(base).map_err(|_| "outside source tree")?;
    let rel = rel.to_string_lossy().replace('\\', "/");
    let clang = clang_pp()?;
    let cache = work.join(DATA).join("cpp-ast");
    fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let (_,limit) = plan(batch::free_memory(),1);
    if limit==0 {return Err("insufficient free memory".into())}
    if headers::EXTS.contains(&ending(Path::new(&rel)).as_str()) {
        let (names, reach) = reachable(&data, &graph, &root);
        let key = headers::norm(&rel);
        let (mut tried, mut why) = (BTreeMap::new(), "no configured .cpp includes it".to_owned());
        for _ in 0..headers::TRIES {
            let Some((from, _)) = headers::assign(&[key.clone()].into(), &reach, &BTreeSet::new(), &tried).pop_first() else { break };
            tried.entry(key.clone()).or_insert_with(BTreeSet::new).insert(from.clone());
            let cfg = graph.find_unit_for_file(&root.join(&names[&from]), &root).ok_or("missing CMake unit")?;
            let unit = Unit {rel:names[&from].clone(),cids:vec![],flags:listing::cpp_flags_from_unit(cfg,&clang),main:false,headers:vec![rel.clone()]};
            match analyze_alone(&unit,&clang,&root,&cache,limit) {
                Ok(d) => match d.headers.first() {
                    Some(h) => return Ok(json!({"source":rel,"from":unit.rel,"drafted":h.items,"deferred":h.deferred,"checks":h.checks,"unchecked":h.unchecked,"android_ast":d.android_ast}).to_string()),
                    None => why = format!("{} declares nothing from it (perhaps only macros)", unit.rel),
                },
                Err(e) => why = format!("{}: {e}", unit.rel),
            }
        }
        return Err(why);
    }
    let cfg = graph.find_unit_for_file(&root.join(&rel), &root).ok_or("missing CMake unit")?;
    let unit = Unit {rel, cids:vec![],flags:listing::cpp_flags_from_unit(cfg,&clang),main:true,headers:vec![]};
    let d = analyze_alone(&unit,&clang,&root,&cache,limit)?;
    Ok(json!({"source":unit.rel,"drafted":d.items,"deferred":d.deferred,"checks":d.checks,"android_ast":d.android_ast}).to_string())
}

/// For one file at a time: a large one gets the same second turn as in a conversion.
fn analyze_alone(unit: &Unit, clang: &Path, root: &Path, cache: &Path, limit: usize) -> Res<Draft> {
    let result = analyze(unit, clang, root, cache, limit);
    if !result.as_ref().is_err_and(|e| exhausted(e)) {
        return result;
    }
    let larger = room(5 * GIB, Duration::from_secs(60), Duration::from_secs(5), &|| false, &batch::free_memory).min(8 * GIB);
    if larger > limit { analyze(unit, clang, root, cache, larger) } else { result }
}

fn analyze(unit: &Unit, clang: &Path, root: &Path, cache: &Path, limit: usize) -> Res<Draft> {
    // The parent owns scratch so even an out-of-memory exit cleans up the listing.
    let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
    let source = root.join(&unit.rel);
    let job = scratch.path().join("job.json");
    let what = serde_json::to_string(&Job { main: unit.main, headers: unit.headers.clone() }).map_err(|e| e.to_string())?;
    write_text(&job, &what)?;
    let done = Program::new(leash::own_exe())
        .args(["--cpp-worker"])
        .args([clang, &source, root, scratch.path(), cache, &job])
        .args(&unit.flags)
        .memory_limit(limit)
        .at_most(Duration::from_secs(420))
        .out(Out::Kept)
        .low()
        .run()
        .map_err(|e| e.to_string())?;
    if done.code != 0 {
        return Err(format!(
            "C++ worker exited {} (peak {:.2} GiB, cap {:.2} GiB): {}",
            done.code,
            done.most_gb,
            limit as f64 / GIB as f64,
            String::from_utf8_lossy(&done.err)
        ));
    }
    serde_json::from_slice::<Res<Draft>>(&done.out)
        .map_err(|e| format!("C++ worker output: {e}"))?
}

fn exhausted(e: &str) -> bool {
    e.starts_with("C++ worker exited") && (e.contains("memory allocation")
        || (e.contains("bumpalo-") && (e.contains("allocation") || e.contains("alloc.rs"))))
}

/// Bytes free above the desktop reserve. Waits while that is less than `need`: other
/// programs take memory for a while and give it back, which is no reason to end a run.
fn room(need: usize, most: Duration, step: Duration, stopped: &dyn Fn() -> bool, free: &dyn Fn() -> f64) -> usize {
    let began = std::time::Instant::now();
    let mut told = false;
    loop {
        let have = ((free() - batch::ROOM).max(0.0) * GIB as f64) as usize;
        if have >= need || stopped() || began.elapsed() >= most {
            return have;
        }
        if !told {
            println!("  [cpp] waiting for memory: {:.2} GiB free above the desktop reserve, {:.2} wanted", have as f64 / GIB as f64, need as f64 / GIB as f64);
            told = true;
        }
        std::thread::sleep(step);
    }
}

#[test]
fn waits_until_other_programs_give_memory_back() {
    let asked = std::cell::Cell::new(0);
    let free = || { asked.set(asked.get() + 1); batch::ROOM + if asked.get() < 3 { 0.2 } else { 4.0 } };
    let ms = Duration::from_millis;
    assert_eq!(room(GIB, ms(5000), ms(1), &|| false, &free), 4 * GIB);
    assert_eq!(asked.get(), 3);
    // It gives up in the end, and at once when the run is stopped.
    assert!(room(GIB, ms(5), ms(1), &|| false, &|| batch::ROOM) < GIB);
    assert!(room(GIB, ms(60_000), ms(1), &|| true, &|| batch::ROOM) < GIB);
}

fn plan(free: f64, max: usize) -> (usize, usize) {
    let budget = ((free - batch::ROOM).max(0.0) * GIB as f64) as usize;
    if budget < GIB {
        return (0, 0);
    }
    let n = (budget / SLOT).max(1).min(max);
    (n, budget.min(SLOT))
}

#[test]
fn workers_keep_room_for_the_desktop() {
    assert_eq!(plan(batch::ROOM + 0.8, 8), (0, 0));
    assert_eq!(plan(batch::ROOM + 2.0, 8), (1, 2 * GIB));
    assert_eq!(plan(batch::ROOM + 8.0, 8), (2, SLOT));
    assert_eq!(plan(batch::ROOM + 12.0, 1), (1, SLOT));
}

const CPP_TU_EXTS: [&str; 4] = [".cpp", ".cc", ".cxx", ".c++"];

/// True when `cards.json` represents a C++ / CMake source project (not a GBA ROM or C-only project).
pub fn is_cpp_project(data: &Value) -> bool {
    if data["cmake_active_units"]["cpp"].as_u64().unwrap_or(0) > 0 {
        return true;
    }
    if let Some(cards) = data["cards"].as_array() {
        return cards.iter().any(|c| {
            let ext = ending(Path::new(text(c, "file")));
            CPP_TU_EXTS.contains(&ext.as_str())
        });
    }
    false
}

fn mod_name_for_rel(rel: &str) -> String {
    let base = rel.rsplit_once('.').map_or(rel, |(b, _)| b);
    base.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>()
        .split('_')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// Keeps `foo.h` apart from `foo.cpp`.
fn header_mod_name(rel: &str) -> String {
    mod_name_for_rel(&format!("{rel}.rs"))
}

/// Raise this when the same C++ gives other Rust than before: drafts of an older
/// number are written again. 2: unsigned arithmetic wraps, `x++` gives the old value.
const DRAFTER: u64 = 3;

/// Drafted by an older version, or a comparison failed that may work after a repair.
fn again(card: &Value) -> bool {
    card["verifier"] != DRAFTER || card["checks_failed"].as_u64().unwrap_or(0) > 0
}

fn brief(e: &str) -> String {
    e.lines().take(2).collect::<Vec<_>>().join(" | ").chars().take(240).collect()
}

/// Processes C++ translation units in `work_dir` into `port_dir/src/cpp/*.rs`, updating card statuses.
/// Finished cards stay finished across reruns.
pub fn run_cpp_cards(
    work_dir: &Path,
    port_dir: &Path,
    max_units: usize,
    at_once: usize,
) -> Res<String> {
    let (data, mut status) = load(work_dir)?;
    let source_root = PathBuf::from(text(&data, "root"));
    let cc_path = {
        let s = text(&data, "cmake_compile_commands");
        (!s.is_empty()).then(|| PathBuf::from(s))
    };
    let graph = cc_path.as_deref().and_then(|cc| {
        let build = cc.parent().unwrap_or(work_dir);
        cmake_graph::parse_compile_commands(cc, build, &source_root).ok()
    });
    let clang_pp_exe = clang_pp()?;

    // Group card IDs by C++ translation unit so each TU's clang++ AST is parsed only once.
    let mut by_file: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut by_header: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in crate::cards::cards(&data) {
        let rel = text(c, "file");
        let ext = ending(Path::new(rel));
        if headers::EXTS.contains(&ext.as_str()) {
            by_header.entry(rel.to_owned()).or_default().push(text(c, "id").to_owned());
        } else if CPP_TU_EXTS.contains(&ext.as_str()) {
            by_file
                .entry(rel.to_owned())
                .or_default()
                .push(text(c, "id").to_owned());
        }
    }

    let cpp_out_dir = port_dir.join("src").join("cpp");
    fs::create_dir_all(&cpp_out_dir).map_err(|e| format!("{}: {e}", cpp_out_dir.display()))?;

    let mut modules: BTreeSet<String> = BTreeSet::new();
    let (mut ok_tus, mut skipped_done, mut blocked_tus, mut boundary_skipped) =
        (0usize, 0usize, 0usize, 0usize);
    let (mut drafted_items, mut deferred_items, mut discovered_funcs) = (0usize, 0usize, 0usize);
    let mut processed = 0usize;
    let mut pending = Vec::new();

    let flags_of = |rel: &str| {
        let abs = source_root.join(rel);
        if let Some(ref g) = graph
            && let Some(unit) = g.find_unit_for_file(&abs, &source_root)
        {
            listing::cpp_flags_from_unit(unit, &clang_pp_exe)
        } else {
            compare_cpp::flags_for_file(&abs, cc_path.as_deref(), Some(&source_root), &clang_pp_exe)
                .0
        }
    };

    for (rel, mut cids) in by_file {
        let mname = mod_name_for_rel(&rel);
        let all_done = cids
            .iter()
            .all(|id| matches!(crate::cards::state(&status, id), "done" | "partial"));
        // Re-draft only generated partials containing invalid syntax from
        // earlier string_view/lambda lowering. Never invalidate verified cards.
        let stale = all_done
            && cids
                .iter()
                .all(|id| crate::cards::state(&status, id) == "partial")
            && fs::read_to_string(cpp_out_dir.join(format!("{mname}.rs"))).is_ok_and(|rs| {
                rs.starts_with("// Auto-drafted from C++ AST")
                    && (rs.contains("&'static str::new(") || rs.contains(": (lambda at ")
                        || cids.iter().any(|id| again(&status[id])))
            });
        if all_done && !stale {
            if cpp_out_dir.join(format!("{mname}.rs")).is_file() {
                modules.insert(mname);
            }
            skipped_done += 1;
            continue;
        }
        cids.retain(|id| crate::cards::state(&status, id) != "done");
        if max_units > 0 && processed >= max_units {
            if cpp_out_dir.join(format!("{mname}.rs")).is_file() {
                modules.insert(mname);
            }
            continue;
        }
        processed += 1;

        let abs = source_root.join(&rel);
        match cpp_boundaries::classify_path(&abs) {
            Boundary::Translate => {}
            other => {
                let reason = format!("boundary: {other:?}");
                for id in &cids {
                    status[id] = json!({"state": "blocked", "reason": reason});
                }
                boundary_skipped += 1;
                continue;
            }
        }

        let flags = flags_of(&rel);
        pending.push(Unit { rel, cids, flags, main: true, headers: vec![] });
    }

    // Headers still to do, by normalized path: how it is written, and its cards.
    let mut open: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for (rel, mut cids) in by_header {
        let mname = header_mod_name(&rel);
        cids.retain(|id| match crate::cards::state(&status, id) {
            "done" => false,
            "partial" => again(&status[id]),
            _ => true,
        });
        if cids.is_empty() {
            if cpp_out_dir.join(format!("{mname}.rs")).is_file() {
                modules.insert(mname);
            }
            skipped_done += 1;
        } else if cpp_boundaries::classify_path(&source_root.join(&rel)) == Boundary::Translate {
            open.insert(headers::norm(&rel), (rel, cids));
        } else {
            for id in &cids {
                status[id] = json!({"state": "blocked", "reason": "boundary: external header"});
            }
            boundary_skipped += 1;
        }
    }
    let (names, reach) = match &graph {
        Some(g) if !open.is_empty() => reachable(&data, g, &source_root),
        _ => Default::default(),
    };
    let mut tried: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut why: BTreeMap<String, String> = BTreeMap::new();
    let (mut ok_headers, mut blocked_headers) = (0usize, 0usize);

    let cache_dir = work_dir.join(DATA).join("cpp-ast");
    fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
    let (mut hits, mut peak_workers) = (0, 0);
    let (mut checked,mut matched,mut alternate)=(0,0,0);
    let stop = work_dir.join(DATA).join("stop");
    // The first pass has the files themselves. The next ones only have headers
    // whose including file failed, each with another file.
    'passes: for pass in 0..headers::TRIES {
    let todo: BTreeSet<String> = open.keys().cloned().collect();
    let busy: BTreeSet<String> = pending.iter().map(|u| headers::norm(&u.rel)).collect();
    for (key, wanted) in headers::assign(&todo, &reach, &busy, &tried) {
        let unit = match pending.iter().position(|u| headers::norm(&u.rel) == key) {
            Some(i) => &mut pending[i],
            None if max_units > 0 && processed >= max_units => continue,
            None => {
                processed += 1;
                let rel = names[&key].clone();
                let flags = flags_of(&rel);
                pending.push(Unit { rel, cids: vec![], flags, main: false, headers: vec![] });
                pending.last_mut().unwrap()
            }
        };
        for header in wanted {
            unit.headers.push(open[&header].0.clone());
            tried.entry(header).or_default().insert(key.clone());
        }
    }
    if pending.is_empty() {
        break;
    }
    if pass > 0 {
        println!("  [cpp] {} headers again, with other files that include them", pending.iter().map(|u| u.headers.len()).sum::<usize>());
    }
    for round in std::mem::take(&mut pending).chunks(batch::ROUND) {
        let mut rest = round;
        while !rest.is_empty() {
            if stop.exists() {
                break 'passes;
            }
            room(GIB + GIB / 8, Duration::from_secs(1800), Duration::from_secs(5), &|| stop.exists(), &batch::free_memory);
            if stop.exists() {
                break 'passes;
            }
            let max = batch::workers(at_once, batch::ROOM).min(rest.len());
            let (n, limit) = plan(batch::free_memory(), max);
            if n == 0 {
                return Err("Less than 1 GiB free above the desktop reserve. Resume when memory is available.".into());
            }
            peak_workers = peak_workers.max(n);
            let (wave, later) = rest.split_at(n);
            rest = later;
            println!(
                "  [cpp] {n} workers, {:.2} GiB limit each, {} queued in round",
                limit as f64 / GIB as f64,
                later.len()
            );
            let results = std::thread::scope(|scope| {
                let jobs: Vec<_> = wave
                    .iter()
                    .map(|unit| {
                        scope
                            .spawn(|| analyze(unit, &clang_pp_exe, &source_root, &cache_dir, limit))
                    })
                    .collect();
                jobs.into_iter()
                    .map(|job| {
                        job.join()
                            .unwrap_or_else(|_| Err("C++ helper failed".into()))
                    })
                    .collect::<Vec<_>>()
            });
            cache::trim(&cache_dir);
            // Publish in source order on the coordinator only.
            for (unit, mut result) in wave.iter().zip(results) {
                // All siblings have exited. Only an allocation failure warrants
                // one larger serial retry, still within the desktop reserve.
                if result.as_ref().is_err_and(|e| exhausted(e)) && !stop.exists()
                {
                    let available = room(5 * GIB, Duration::from_secs(180), Duration::from_secs(5), &|| stop.exists(), &batch::free_memory);
                    let larger = available.min(8 * GIB);
                    if larger > limit {
                        println!(
                            "  [cpp] {}: retry alone with {:.2} GiB",
                            unit.rel,
                            larger as f64 / GIB as f64
                        );
                        result = analyze(unit, &clang_pp_exe, &source_root, &cache_dir, larger);
                    }
                }
                // The unit's own cards first, then the headers it showed.
                let mut pieces = Vec::new();
                match result {
                    Ok(d) => {
                        hits += usize::from(d.hit);
                        alternate += usize::from(d.android_ast);
                        if unit.main {
                            let own = Header { rel: unit.rel.clone(), checks: d.checks, unchecked: d.android_ast, templates: false, items: d.items, deferred: d.deferred, funcs: d.funcs, code: d.code };
                            pieces.push((mod_name_for_rel(&unit.rel), unit.cids.clone(), d.android_ast, false, Ok(own)));
                        }
                        for h in d.headers {
                            if h.items == 0 && h.deferred.is_empty() {
                                let key = headers::norm(&h.rel);
                                if h.templates {
                                    why.insert(key, format!("nothing to draft in it: {} does not use its templates", unit.rel));
                                } else if let Some((_, cids)) = open.remove(&key) {
                                    let reason = "nothing to draft in it: it only declares what other files define";
                                    for id in cids {
                                        status[&id] = json!({"state": "blocked", "reason": reason});
                                    }
                                    blocked_headers += 1;
                                }
                                continue;
                            }
                            if let Some((rel, cids)) = open.remove(&headers::norm(&h.rel)) {
                                pieces.push((header_mod_name(&rel), cids, d.android_ast, true, Ok(h)));
                            }
                        }
                        for rel in &unit.headers {
                            let key = headers::norm(rel);
                            if open.contains_key(&key) {
                                why.entry(key).or_insert_with(|| format!("{} declares nothing from it (perhaps only macros)", unit.rel));
                            }
                        }
                    }
                    Err(e) => {
                        for rel in &unit.headers {
                            why.insert(headers::norm(rel), format!("{}: {}", unit.rel, brief(&e)));
                        }
                        if unit.main {
                            pieces.push((mod_name_for_rel(&unit.rel), unit.cids.clone(), false, false, Err(e)));
                        } else {
                            println!("  [cpp] {}: blocked ({})", unit.rel, brief(&e));
                        }
                    }
                }
                for (mname, cids, android_ast, is_header, piece) in pieces {
                let (ok_count, blocked_count) = if is_header {(&mut ok_headers, &mut blocked_headers)} else {(&mut ok_tus, &mut blocked_tus)};
                let cids = &cids;
                match piece {
                    Ok(Header {
                        rel,
                        checks,
                        unchecked,
                        templates: _,
                        items: n_drafted,
                        deferred,
                        funcs: n_funcs,
                        code: rs_code,
                    }) => {
                        let n_deferred = deferred.len();
                        for (item, reason) in deferred {
                            eprintln!("  [cpp] deferred {item}: {reason}");
                        }
                        let dest_rs = cpp_out_dir.join(format!("{mname}.rs"));
                        let passed = checks.iter().filter(|c| c.passed()).count();
                        checked+=checks.len();
                        matched+=passed;
                        let target = if android_ast {"Android x86_64 analysis only"} else {"Windows x86_64"};
                        let evidence = work_dir.join(DATA).join("cpp-checks");
                        fs::create_dir_all(&evidence).map_err(|e| e.to_string())?;
                        write_text(&evidence.join(format!("{mname}.json")), &json!({"source":rel,"checks":checks,"target":target}).to_string())?;
                        if !checks.is_empty() {
                            println!("  [cpp] {rel}: {passed}/{} integer function checks passed", checks.len());
                        }
                        write_text(&dest_rs, &rs_code)?;
                        modules.insert(mname.clone());
                        drafted_items += n_drafted;
                        deferred_items += n_deferred;
                        discovered_funcs += n_funcs;
                        if n_drafted > 0 || n_deferred == 0 {
                            let from = if is_header { format!(", read through {}", unit.rel) } else { String::new() };
                            let from = if unchecked && !android_ast { format!("{from}, not compared for lack of time") } else { from };
                            let note = format!(
                                "drafted to src/cpp/{mname}.rs ({n_drafted} items, {n_funcs} harness-ready, {passed} matched, {target}{from}); runtime parity pending"
                            );
                            for id in cids {
                                status[id] = json!({"state": "partial", "part": note, "file": format!("src/cpp/{mname}.rs"), "drafted": n_drafted, "deferred": n_deferred, "verifier":DRAFTER, "checks_passed":passed,"checks_failed":checks.len()-passed});
                            }
                            *ok_count += 1;
                        } else {
                            let reason = format!("draft_cpp deferred {n_deferred} item(s)");
                            for id in cids {
                                status[id] = json!({"state": "blocked", "reason": reason});
                            }
                            *blocked_count += 1;
                        }
                        println!(
                            "  [cpp] {rel}: drafted {n_drafted}, deferred {n_deferred}, harness-ready {n_funcs}"
                        );
                    }
                    Err(e) => {
                        let short = brief(&e);
                        for id in cids {
                            status[id] = json!({"state": "blocked", "reason": short});
                        }
                        *blocked_count += 1;
                        println!("  [cpp] {}: blocked ({short})", unit.rel);
                    }
                }
                }
                save(work_dir, &status)?;
            }
        }
    }
    }

    // Set aside only what has no file left to try. The rest stays open for the next run.
    let left = headers::assign(&open.keys().cloned().collect(), &reach, &BTreeSet::new(), &tried);
    let more: BTreeSet<&String> = left.values().flatten().collect();
    for (key, (_, cids)) in &open {
        if more.contains(key) && tried.get(key).map_or(0, BTreeSet::len) < headers::TRIES {
            continue;
        }
        let reason = match why.get(key) {
            Some(reason) => reason.as_str(),
            None if tried.contains_key(key) => continue, // stopped before its turn
            None => "no configured .cpp includes it",
        };
        for id in cids {
            status[id] = json!({"state": "blocked", "reason": reason});
        }
        blocked_headers += 1;
    }

    // Write module index for `port/src/cpp/mod.rs`.
    let mod_rs = modules
        .iter()
        .map(|m| format!("pub mod {m};"))
        .collect::<Vec<_>>()
        .join("\n");
    write_text(
        &cpp_out_dir.join("mod.rs"),
        &format!("// Generated by rom2rust runner_cpp.\n{mod_rs}\n"),
    )?;
    let lib_rs = port_dir.join("src").join("lib.rs");
    if lib_rs.is_file() {
        let existing = fs::read_to_string(&lib_rs).unwrap_or_default();
        if !existing.contains("pub mod cpp;") {
            write_text(&lib_rs, &format!("{existing}\npub mod cpp;\n"))?;
        }
    }

    save(work_dir, &status)?;
    let _ = write_whole(
        &work_dir.join(DATA).join("cpp_run.json"),
        &json!({
            "round_size": batch::ROUND,
            "peak_workers": peak_workers,
            "cache_hits": hits,
            "drafted_tus": ok_tus,
            "drafted_headers": ok_headers,
            "blocked_headers": blocked_headers,
            "skipped_done": skipped_done,
            "blocked_tus": blocked_tus,
            "boundary_skipped": boundary_skipped,
            "drafted_items": drafted_items,
            "deferred_items": deferred_items,
            "harness_ready_funcs": discovered_funcs,
            "checked":checked,"matched":matched,"alternate":alternate,
        })
        .to_string(),
    );

    Ok(format!(
        "C++ run finished: {ok_tus} TU(s) drafted ({skipped_done} already done), {blocked_tus} blocked, {boundary_skipped} external boundary skipped; \
         {ok_headers} header(s) drafted, {blocked_headers} blocked; \
         {drafted_items} items drafted, {deferred_items} deferred, {discovered_funcs} functions harness-ready, {hits} cache hits, peak {peak_workers} workers."
    ))
}
