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
pub(crate) mod progress;
mod gather;
pub mod compile;
mod headers;
mod libraries;
mod starts;
mod tables;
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
    /// The versions that it makes of the templates in headers.
    versions: Vec<draft_cpp::Version>,
    /// What it uses of libraries.
    needs: draft_cpp::library::Needs,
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
    /// Where the results of earlier comparisons are. None: only draft.
    evidence: Option<PathBuf>,
    headers: Vec<String>,
    /// All files of the project that get a draft: a name of another one is written with its module.
    files: Vec<String>,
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
        let load = |args: &[OsString]| cache::tree(Path::new(clang),args,source,root,
            Path::new(scratch),Path::new(cache_dir));
        // CMake's precompiled header only makes the original's own build faster. A file that cannot do without gets it back.
        let (mut flags, mut quick) = without_quick(flags);
        let mut android_ast = flags.iter().any(|a| cmake_graph::arm64_target(&a.to_string_lossy()));
        // Read past a stop that a header sets for this compiler. What is read so is not an oracle.
        let mut past_stop = false;
        let mut read = load(&flags);
        for _ in 0..4 {
            let Err(e) = &read else { break };
            let more = match past_stops(e, root, &Path::new(cache_dir).with_file_name("cpp-overlay"))? {
                Some(more) => { past_stop = true; more }
                None => match missing_include(e).filter(|m| !flags.ends_with(m)) {
                    Some(more) => more,
                    None if !quick.is_empty() && !e.contains("Unsupported configuration") => std::mem::take(&mut quick),
                    None => break,
                },
            };
            flags.extend(more);
            read = load(&flags);
        }
        let (raw, hit) = match read {
            Err(e) if (past_stop || e.contains("Unsupported configuration")) && flags.iter().any(|v|v=="--target=x86_64-pc-windows-msvc") => {
                // Use the NDK's actual target and libc++ for analysis. This
                // must never serve as an oracle for a Windows executable.
                android_ast=true;
                load(&android_flags(&flags)).map_err(|other|format!("{e} | Android AST after host configuration rejection: {other}"))?
            }
            result => result?,
        };
        let flags = flags.as_slice();
        let unsure = android_ast || past_stop;
        let arena = bumpalo::Bump::new();
        let pruned = ast::unpack(&raw, &arena, android_ast).ok_or("the packed tree is damaged")?;
        let home = home(root, &job.files);
        let unit = verify::unit_key(&raw, Path::new(clang), flags);
        let mine: BTreeSet<String> = job.headers.iter().map(|h| spelled(&root.join(h))).chain(job.main.then(|| spelled(source))).collect();
        let from = tables::From { clang: Path::new(clang), flags, source, root, cache: Path::new(cache_dir), unit: &unit };
        let pruned = tables::fill(pruned, &|file| mine.contains(&spelled(Path::new(file))), &from, &arena);
        let pruned = draft_cpp::alike::named_alike(pruned, &arena);
        let pruned = draft_cpp::alike::worked_out(pruned, &arena);
        let pruned = draft_cpp::alike::without_own_threads(pruned, &|file| home(file).is_some(), &arena);
        let before = |module: String| job.evidence.as_ref().map_or_else(Vec::new, |dir| verify::earlier(&dir.join(format!("{module}.json"))));
        let known = draft_cpp::index(pruned, Some(&home));
        let versions = draft_cpp::draft_versions(pruned, &home, &mut known.fork());
        let mut draft = Draft { needs: Default::default(), versions, android_ast, checks: vec![], items: 0, deferred: vec![], funcs: 0, code: String::new(), hit, headers: vec![] };
        if job.main {
            let want = spelled(source);
            let report = draft_cpp::draft_indexed(pruned, &want, known.fork());
            if !unsure && job.evidence.is_some() {
                let rel = source.strip_prefix(root).unwrap_or(source).to_string_lossy().replace('\\', "/");
                draft.checks = verify::verify(pruned, source, &want, Path::new(clang), flags, &report.rust_code, &known, &unit, &before(mod_name_for_rel(&rel)));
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
            let unchecked = unsure || job.evidence.is_none() || began.elapsed() > CHECKING;
            let checks = if unchecked {vec![]} else {verify::verify(pruned, source, &want, Path::new(clang), flags, &report.rust_code, &known, &unit, &before(header_mod_name(&rel)))};
            let own = home(file).map(|m| draft_cpp::places::version_module(&m, file));
            let made = || draft.versions.iter().filter(|v| Some(&v.module) == own.as_ref());
            let items = report.drafted_items.len() + made().filter(|v| !v.code.is_empty()).count();
            let deferred = report.deferred.into_iter().chain(made().flat_map(|v| v.deferred.clone())).collect();
            draft.headers.push(Header {
                rel,
                checks,
                unchecked,
                templates: ast::walk(pruned).any(|n| n.loc.file == file && matches!(n.kind, "ClassTemplateDecl" | "FunctionTemplateDecl")),
                items,
                deferred,
                funcs: compare_cpp::discover_cpp_funcs(pruned, Path::new(file)).0.len(),
                code: report.rust_code,
            });
        }
        draft.needs = known.needs();
        Ok(draft)
    })();
    serde_json::to_writer(std::io::stdout().lock(), &result).map_err(|e| e.to_string())
}

/// Which module a file of the project has, by the name that Clang gives the file.
fn home(root: &Path, files: &[String]) -> draft_cpp::places::Home {
    let base = headers::norm(&root.to_string_lossy());
    let modules: BTreeMap<String, String> = files.iter().map(|rel| {
        let header = headers::EXTS.contains(&ending(Path::new(rel)).as_str());
        (format!("{base}/{}", headers::norm(rel)), if header { header_mod_name(rel) } else { mod_name_for_rel(rel) })
    }).collect();
    let seen = std::cell::RefCell::new(BTreeMap::<String, Option<String>>::new());
    std::rc::Rc::new(move |file: &str| {
        if let Some(found) = seen.borrow().get(file) {
            return found.clone();
        }
        let found = modules.get(&headers::norm(file)).cloned();
        seen.borrow_mut().insert(file.to_owned(), found.clone());
        found
    })
}

/// The files of the project that get a draft.
fn own_files(data: &Value, root: &Path) -> Vec<String> {
    let files: BTreeSet<&str> = crate::cards::cards(data).iter().map(|c| text(c, "file")).collect();
    files.into_iter().filter(|f| {
        let ext = ending(Path::new(f));
        (headers::EXTS.contains(&ext.as_str()) || CPP_TU_EXTS.contains(&ext.as_str()))
            && cpp_boundaries::classify_path(&root.join(f)) == Boundary::Translate
    }).map(str::to_owned).collect()
}

/// Files with code that other such files take in with `#include`, each with those. Alone they may well be empty.
fn taken_in(files: &[String], root: &Path) -> BTreeMap<String, Vec<String>> {
    let units: Vec<&String> = files.iter().filter(|f| CPP_TU_EXTS.contains(&ending(Path::new(f)).as_str())).collect();
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for by in &units {
        let text = fs::read(root.join(by)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        for name in headers::included(&text).filter(|n| CPP_TU_EXTS.contains(&ending(Path::new(n)).as_str())) {
            let here = Path::new(by.as_str()).parent().map_or_else(String::new, |d| headers::norm(&d.join(name).to_string_lossy()));
            let end = format!("/{}", headers::norm(name));
            if let Some(it) = units.iter().find(|u| headers::norm(u) == here).or_else(|| units.iter().find(|u| format!("/{}", headers::norm(u)).ends_with(&end))) && it != by {
                found.entry((*it).clone()).or_default().push((*by).clone());
            }
        }
    }
    found
}

#[test]
fn code_that_other_code_takes_in_is_found() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/a")).unwrap();
    for (file, text) in [("src/a/one.cpp", "#include \"a/part.cpp\"\n"), ("src/a/two.cpp", "#include \"part.cpp\"\n#include \"a.h\"\n"), ("src/a/part.cpp", "")] {
        fs::write(dir.path().join(file), text).unwrap();
    }
    let files = ["src/a/one.cpp", "src/a/part.cpp", "src/a/two.cpp", "src/a/a.h"].map(str::to_owned);
    assert_eq!(taken_in(&files, dir.path()), BTreeMap::from([("src/a/part.cpp".to_owned(), vec!["src/a/one.cpp".to_owned(), "src/a/two.cpp".to_owned()])]));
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

/// The files that Clang could not read, when all that stopped it are lines with `#error`: the arguments
/// that let it read these files without those lines. The files themselves stay as they are.
fn past_stops(said: &str, root: &Path, dir: &Path) -> Res<Option<Vec<OsString>>> {
    let stop = |line: &str| line.trim_start().strip_prefix('#').is_some_and(|l| l.trim_start().starts_with("error"));
    let mut found: BTreeMap<PathBuf, BTreeSet<usize>> = BTreeMap::new();
    for line in said.lines().filter(|l| l.contains(" error: ")) {
        let mut parts = line.split(" error: ").next().unwrap_or_default().trim_end_matches(':').rsplitn(3, ':');
        let (_, row, file) = (parts.next(), parts.next().and_then(|r| r.trim().parse::<usize>().ok()), parts.next());
        let (Some(row), Some(file)) = (row, file) else { return Ok(None) };
        let file = root.join(file);
        let text = String::from_utf8_lossy(&fs::read(&file).unwrap_or_default()).into_owned();
        if !text.lines().nth(row.wrapping_sub(1)).is_some_and(stop) {
            return Ok(None);
        }
        found.entry(file).or_default().insert(row);
    }
    if found.is_empty() {
        return Ok(None);
    }
    let mut roots = Vec::new();
    let mut names = String::new();
    for (file, rows) in found {
        let bytes = fs::read(&file).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(bytes.len());
        for (i, line) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
            // Blanks, so that every other place in the file stays where it is.
            if rows.contains(&(i + 1)) { out.extend(line.iter().map(|b| if matches!(b, b'\r' | b'\n') { *b } else { b' ' })) } else { out.extend(line) }
        }
        let name = format!("{}.txt", crate::types::plain_name(&file.to_string_lossy()));
        let copy = dir.join(&name);
        keep_file(&copy, &out)?;
        names += &name;
        roots.push(json!({"type": "directory", "name": file.parent(), "contents": [{"type": "file", "name": file.file_name().map(|n| n.to_string_lossy()), "external-contents": copy}]}));
    }
    let list = dir.join(format!("{:016x}.yaml", names.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))));
    keep_file(&list, json!({"version": 0, "case-sensitive": "false", "use-external-names": "false", "roots": roots}).to_string().as_bytes())?;
    Ok(Some(crate::cmd!["-ivfsoverlay", list]))
}

/// Several workers can want the same file, so it only ever appears whole.
fn keep_file(file: &Path, bytes: &[u8]) -> Res<()> {
    if fs::read(file).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    let dir = file.parent().ok_or("no folder")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut tmp, bytes).map_err(|e| e.to_string())?;
    tmp.persist(file).map(drop).map_err(|e| e.to_string())
}

/// A header of the C++ library that the original only gets through another one of its own compiler.
fn missing_include(said: &str) -> Option<Vec<OsString>> {
    [("bit_cast", "bit")].iter().find(|(name, _)| said.contains(&format!("no member named '{name}' in namespace 'std'"))).map(|(_, h)| crate::cmd!["-include", h])
}

/// The flags without `cmake_pch.hxx`, and that part.
fn without_quick(flags: &[OsString]) -> (Vec<OsString>, Vec<OsString>) {
    let Some(i) = flags.windows(2).position(|w| w[0] == "-include" && w[1].to_string_lossy().replace('\\', "/").ends_with("/cmake_pch.hxx")) else { return (flags.to_vec(), vec![]) };
    ([&flags[..i], &flags[i + 2..]].concat(), flags[i..i + 2].to_vec())
}

#[test]
fn a_precompiled_header_is_only_for_those_that_need_it() {
    let flags = crate::cmd!["-DA", "-include", "C:\\b/x\\cmake_pch.hxx", "-DB"];
    assert_eq!(without_quick(&flags), (crate::cmd!["-DA", "-DB"], crate::cmd!["-include", "C:\\b/x\\cmake_pch.hxx"]));
    assert_eq!(without_quick(&flags[..1]), (crate::cmd!["-DA"], vec![]));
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
    let index = graph.by_source();
    let (mut names, mut reach) = (BTreeMap::new(), BTreeMap::new());
    for rel in of(&CPP_TU_EXTS) {
        if let Some(cfg) = index.get(&rel.to_lowercase()).copied().or_else(|| graph.find_unit_for_file(&root.join(&rel), root)) {
            reach.insert(headers::norm(&rel), includes.reached(&rel, cfg));
            names.insert(headers::norm(&rel), rel);
        }
    }
    (names, reach)
}

/// Compiles all drafts that a project has now. The causes go to `cards/.rom2rust/cpp-compile.json`.
pub fn compile_drafts(project: &Path) -> Res<String> {
    let out = project.join("port").join("src").join("cpp");
    let versions = project.join("cards").join(DATA).join("cpp-versions");
    let keep = project.join("cards").join(DATA).join("cpp-gaps");
    compile::restore(&project.join("port"), &keep)?;
    if versions.is_dir() {
        let mut modules: BTreeSet<String> = fs::read_dir(&out).map_err(|e| e.to_string())?.flatten()
            .filter_map(|f| Some((f.path(), f.file_name().to_str()?.strip_suffix(".rs")?.to_owned())))
            .filter(|(path, m)| m != "mod" && m != "names" && fs::read_to_string(path).is_ok_and(|t| t.lines().take(5).any(|l| l.starts_with(draft_cpp::NAMESPACES))))
            .map(|(_, m)| m).collect();
        gather::gather(&out, &versions, &mut modules)?;
        write_modules(&out, &modules)?;
    }
    let found = compile::compile(&project.join("port"), Some(&keep))?;
    write_whole(&project.join("cards").join(DATA).join("cpp-compile.json"), &serde_json::to_string_pretty(&found).map_err(|e| e.to_string())?)?;
    Ok(compile::told(&found, 25))
}

fn write_modules(out: &Path, modules: &BTreeSet<String>) -> Res<()> {
    let list: String = modules.iter().map(|m| format!("pub mod {m};\n")).collect();
    let mut start = String::new();
    for m in modules.iter().filter(|m| !matches!(m.as_str(), "library" | "names" | "cpp_own")) {
        let text = fs::read_to_string(out.join(format!("{m}.rs"))).unwrap_or_default();
        start.extend(made_at_start(&text).into_iter().map(|path| format!("    {m}::{path}.at();\n")));
    }
    write_text(&out.join("mod.rs"), &format!("// Generated by rom2rust runner_cpp.\n{list}
/// Makes the variables that C++ makes before `main`, file by file and in the order in which they stand there.
/// One that needs another is right in any order, for that one is made when it is used first.
pub fn cpp_start() {{\n{start}}}\n"))?;
    starts::programs(out, modules)
}

/// The variables of a drafted file that need code to be made. Those that are not translated wait until something uses them.
fn made_at_start(text: &str) -> Vec<String> {
    let (mut inside, mut found): (Vec<(usize, &str)>, _) = (Vec::new(), Vec::new());
    for line in text.lines() {
        let bare = line.trim_start();
        let deep = line.len() - bare.len();
        if bare == "}" && inside.last().is_some_and(|(at, _)| *at == deep) {
            inside.pop();
        } else if let Some(name) = bare.strip_prefix("pub mod ").and_then(|n| n.strip_suffix(" {")) {
            inside.push((deep, name));
        } else if let Some((name, rest)) = bare.strip_prefix("pub static ").and_then(|n| n.split_once(": "))
            && rest.split('<').next().is_some_and(|t| t.ends_with("CppGlobal")) && !rest.contains("|| unimplemented!(") {
            found.push(inside.iter().map(|(_, m)| *m).chain([name]).collect::<Vec<_>>().join("::"));
        }
    }
    found
}

#[test]
fn variables_are_made_in_their_order() {
    let text = "pub static B: crate::cpp::library::CppGlobal<u32> = crate::cpp::library::CppGlobal::new(|| 1);\npub mod A {\n    pub mod r#in {\n        pub static C: crate::cpp::library::CppGlobal<X> = crate::cpp::library::CppGlobal::new(|| {\n        });\n    }\n    pub static D: u32 = 1;\n    pub static E: crate::cpp::library::CppGlobal<X> = crate::cpp::library::CppGlobal::new(|| unimplemented!(\"x\"));\n}\npub static F: crate::cpp::library::CppGlobal<u8> = z;\n";
    assert_eq!(made_at_start(text), ["B", "A::r#in::C", "F"]);
}

/// Drafts all of a project again into the new folder `to` and compiles that. The project stays as it is,
/// and nothing is compared with the original: this shows what a change of the drafter does. With `only`, a
/// list of files, one on each line, an earlier trial in `to` keeps the drafts of all others.
pub fn trial(project: &Path, to: &Path, only: Option<&Path>) -> Res<String> {
    let from = project.join("cards").join(DATA);
    let (cards, port) = (to.join("cards"), to.join("port"));
    if fs::read_dir(to).is_ok_and(|mut d| d.next().is_some()) && !to.join("trial.txt").is_file() {
        return Err(format!("{} is not empty and no earlier trial", to.display()));
    }
    fs::create_dir_all(cards.join(DATA)).map_err(|e| e.to_string())?;
    fs::create_dir_all(port.join("src")).map_err(|e| e.to_string())?;
    write_text(&to.join("trial.txt"), "A trial of rom2rust trial-cpp. It can be deleted.\n")?;
    for f in fs::read_dir(project.join(starts::OWN)).into_iter().flatten().flatten() {
        fs::create_dir_all(to.join(starts::OWN)).map_err(|e| e.to_string())?;
        fs::copy(f.path(), to.join(starts::OWN).join(f.file_name())).map_err(|e| e.to_string())?;
    }
    // Cards of files that the pipeline adds itself, and that are drafted here already.
    let before: Vec<(String, String)> = load(&cards).map(|(data, _)| crate::cards::cards(&data).iter().map(|c| (text(c, "id").to_owned(), text(c, "file").to_owned())).collect()).unwrap_or_default();
    fs::copy(from.join("cards.json"), cards.join(DATA).join("cards.json")).map_err(|e| e.to_string())?;
    let state = cards.join(DATA).join("status.json");
    if let Some(only) = only {
        let list = fs::read_to_string(only).map_err(|e| format!("{}: {e}", only.display()))?;
        let again: BTreeSet<String> = list.lines().map(|l| headers::norm(l.trim())).filter(|l| !l.is_empty()).collect();
        let data = load(&cards)?.0;
        // Only this folder's own state, which no project ever reads.
        let all = crate::cards::cards(&data);
        let status: serde_json::Map<String, Value> = all.iter().map(|c| (text(c, "id").to_owned(), text(c, "file").to_owned())).chain(before).filter(|c| !again.contains(&headers::norm(&c.1)))
            .map(|c| (c.0, json!({"state": "partial", "verifier": DRAFTER}))).collect();
        write_text(&state, &serde_json::to_string(&status).map_err(|e| e.to_string())?)?;
    } else {
        write_text(&state, "{}")?;
    }
    fs::copy(project.join("port").join("src").join("lib.rs"), port.join("src").join("lib.rs")).map_err(|e| e.to_string())?;
    run_cpp_cards(&cards, &port, 0, 0, Some(&from.join("cpp-ast")))
}

/// Diagnose one configured unit with the same bounded worker as convert. `to` gets the draft.
pub fn check_unit(work: &Path, file: &Path, to: Option<&Path>) -> Res<String> {
    let keep = |code: &str| to.map_or(Ok(()), |to| write_text(to, code));
    let (mut data, _) = load(work)?;
    let root = PathBuf::from(text(&data, "root"));
    let cc = PathBuf::from(text(&data, "cmake_compile_commands"));
    let mut graph = cmake_graph::parse_compile_commands(&cc, cc.parent().unwrap_or(work), &root)?;
    if text(&data, "cpp_target") == "android-arm64" {
        graph.require_arm64()?;
    }
    libraries::along(&mut data, &mut graph, &root)?;
    starts::along(work, &mut data, &mut graph, &root)?;
    let source = root.join(file).canonicalize().map_err(|e| e.to_string())?;
    let base = root.canonicalize().map_err(|e| e.to_string())?;
    let rel = source.strip_prefix(base).map_err(|_| "outside source tree")?;
    let rel = rel.to_string_lossy().replace('\\', "/");
    let files = own_files(&data, &root);
    let clang = clang_pp()?;
    let cache = work.join(DATA).join("cpp-ast");
    fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let evidence = work.join(DATA).join("cpp-checks");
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
            let unit = Unit {rel:names[&from].clone(),cids:vec![],flags:libraries::as_said(&names[&from],listing::cpp_flags_from_unit(cfg,&clang)),main:false,headers:vec![rel.clone()]};
            match analyze_alone(&unit,&files,&clang,&root,&cache,Some(&evidence),limit) {
                Ok(d) => match d.headers.first() {
                    Some(h) => {keep(&h.code)?; return Ok(json!({"source":rel,"from":unit.rel,"drafted":h.items,"deferred":h.deferred,"checks":h.checks,"unchecked":h.unchecked,"android_ast":d.android_ast}).to_string())},
                    None => why = format!("{} declares nothing from it (perhaps only macros)", unit.rel),
                },
                Err(e) => why = format!("{}: {e}", unit.rel),
            }
        }
        return Err(why);
    }
    let cfg = graph.find_unit_for_file(&root.join(&rel), &root).ok_or("missing CMake unit")?;
    let flags = libraries::as_said(&rel, listing::cpp_flags_from_unit(cfg,&clang));
    let unit = Unit {rel, cids:vec![],flags,main:true,headers:vec![]};
    let d = analyze_alone(&unit,&files,&clang,&root,&cache,Some(&evidence),limit)?;
    keep(&d.code)?;
    Ok(json!({"source":unit.rel,"drafted":d.items,"deferred":d.deferred,"checks":d.checks,"android_ast":d.android_ast}).to_string())
}

/// For one file at a time: a large one gets the same second turn as in a conversion.
fn analyze_alone(unit: &Unit, files: &[String], clang: &Path, root: &Path, cache: &Path, evidence: Option<&Path>, limit: usize) -> Res<Draft> {
    let result = analyze(unit, files, clang, root, cache, evidence, limit);
    if !result.as_ref().is_err_and(|e| exhausted(e)) {
        return result;
    }
    let larger = room(5 * GIB, Duration::from_secs(60), Duration::from_secs(5), &|| false, &batch::free_memory).min(8 * GIB);
    if larger > limit { analyze(unit, files, clang, root, cache, evidence, larger) } else { result }
}

fn analyze(unit: &Unit, files: &[String], clang: &Path, root: &Path, cache: &Path, evidence: Option<&Path>, limit: usize) -> Res<Draft> {
    // The parent owns scratch so even an out-of-memory exit cleans up the listing.
    let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
    let source = root.join(&unit.rel);
    let job = scratch.path().join("job.json");
    let what = serde_json::to_string(&Job { main: unit.main, evidence: evidence.map(Path::to_owned), headers: unit.headers.clone(), files: files.to_vec() }).map_err(|e| e.to_string())?;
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
/// number are written again. 9: one Rust place for every name, references as pointers, globals made on first use.
const DRAFTER: u64 = 14;

/// Drafted by an older version, or a comparison failed or the draft is no valid Rust, which
/// may work after a repair.
fn again(card: &Value) -> bool {
    card["verifier"] != DRAFTER || card["checks_failed"].as_u64().unwrap_or(0) > 0 || card["not_rust"] == true
}

// A missing output must be regenerated. Verified cards are removed before this check.
fn reusable(path: &Path, ids: &[String], status: &Value, keep_older: bool) -> bool {
    if !ids.iter().all(|id| {
        let card = &status[id];
        card["state"] == "partial" && (!again(card) || (keep_older
            && card["verifier"].as_u64().is_some_and(|v| v < DRAFTER)
            && progress::clean_draft(card)))
    }) {
        return false;
    }
    fs::read_to_string(path).is_ok_and(|rs| {
        !rs.trim().is_empty() && !(rs.starts_with("// Auto-drafted from C++ AST")
            && (rs.contains("&'static str::new(") || rs.contains(": (lambda at ")))
    })
}

#[test]
fn cpp_progress_reuses_current_drafts_and_rebuilds_missing_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("draft.rs");
    let ids = ["a".to_string()];
    let mut status = json!({"a":{"state":"partial","verifier":DRAFTER,"checks_failed":0}});
    assert!(!reusable(&file, &ids, &status, true));
    fs::write(&file, "fn f() {}").unwrap();
    assert!(reusable(&file, &ids, &status, false));
    status["a"]["verifier"] = json!(DRAFTER - 1);
    status["a"]["drafted"] = json!(2);
    status["a"]["deferred"] = json!(0);
    assert!(!reusable(&file, &ids, &status, false));
    assert!(reusable(&file, &ids, &status, true));
    status["a"]["deferred"] = json!(1);
    assert!(!reusable(&file, &ids, &status, true));
    status["a"]["deferred"] = json!(0);
    status["a"]["checks_failed"] = json!(1);
    assert!(!reusable(&file, &ids, &status, true));
}

fn brief(e: &str) -> String {
    e.lines().take(2).collect::<Vec<_>>().join(" | ").chars().take(240).collect()
}

/// Processes C++ translation units in `work_dir` into `port_dir/src/cpp/*.rs`, updating card statuses.
/// Finished cards stay finished across reruns. `trial` is where the trees of the real project are:
/// then this one is only drafted and compiled, not compared.
pub fn run_cpp_cards(
    work_dir: &Path,
    port_dir: &Path,
    max_units: usize,
    at_once: usize,
    trial: Option<&Path>,
) -> Res<String> {
    run_with_resume(work_dir, port_dir, max_units, at_once, trial, false)
}

pub(crate) fn run_with_resume(
    work_dir: &Path,
    port_dir: &Path,
    max_units: usize,
    at_once: usize,
    trial: Option<&Path>,
    keep_older: bool,
) -> Res<String> {
    let (mut data, mut status) = load(work_dir)?;
    let source_root = PathBuf::from(text(&data, "root"));
    let cc_path = {
        let s = text(&data, "cmake_compile_commands");
        (!s.is_empty()).then(|| PathBuf::from(s))
    };
    let arm64 = text(&data, "cpp_target") == "android-arm64";
    let mut graph = cc_path.as_deref().and_then(|cc| {
        let build = cc.parent().unwrap_or(work_dir);
        cmake_graph::parse_compile_commands(cc, build, &source_root).ok()
    });
    if arm64 {
        graph.as_ref().ok_or("Missing or unreadable Android ARM64 compile database.")?.require_arm64()?;
    }
    if let Some(graph) = &mut graph && libraries::along(&mut data, graph, &source_root)? + starts::along(work_dir, &mut data, graph, &source_root)? > 0 {
        write_whole(&work_dir.join(DATA).join("cards.json"), &crate::json::indented(&data, 1, true))?;
    }
    let clang_pp_exe = clang_pp()?;
    let files = own_files(&data, &source_root);
    let versions_dir = work_dir.join(DATA).join("cpp-versions");
    fs::create_dir_all(&versions_dir).map_err(|e| e.to_string())?;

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

    let index = graph.as_ref().map(|g| g.by_source()).unwrap_or_default();
    let flags_of = |rel: &str| -> Res<Vec<OsString>> {
        let abs = source_root.join(rel);
        if let Some(unit) = index.get(&rel.to_lowercase()).copied()
            .or_else(|| graph.as_ref()?.find_unit_for_file(&abs, &source_root))
        {
            Ok(libraries::as_said(rel, listing::cpp_flags_from_unit(unit, &clang_pp_exe)))
        } else if arm64 {
            Err(format!("Missing Android compile command for {rel}"))
        } else {
            Ok(compare_cpp::flags_for_file(&abs, cc_path.as_deref(), Some(&source_root), &clang_pp_exe).0)
        }
    };

    let inside = taken_in(&files, &source_root);
    let mut parts: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for (rel, mut cids) in by_file {
        let mname = mod_name_for_rel(&rel);
        cids.retain(|id| crate::cards::state(&status, id) != "done");
        let draft = cpp_out_dir.join(format!("{mname}.rs"));
        if cids.is_empty() || (trial.is_some() && cids.iter().all(|id| status[id]["state"] == "partial"))
            || reusable(&draft, &cids, &status, keep_older)
        {
            if draft.is_file() {
                modules.insert(mname);
            }
            skipped_done += 1;
            continue;
        }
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

        if inside.contains_key(&rel) {
            parts.insert(headers::norm(&rel), (rel, cids));
            continue;
        }
        let flags = flags_of(&rel)?;
        pending.push(Unit { rel, cids, flags, main: true, headers: vec![] });
    }
    // Each file that takes one in shows a part of it, or all. The draft of the one that shows most stays.
    for (rel, _) in parts.values() {
        for by in &inside[rel] {
            if let Some(unit) = pending.iter_mut().find(|u| u.rel == *by) {
                unit.headers.push(rel.clone());
            } else {
                pending.push(Unit { rel: by.clone(), cids: vec![], flags: flags_of(by)?, main: false, headers: vec![rel.clone()] });
            }
        }
    }
    let mut most: BTreeMap<String, usize> = BTreeMap::new();

    // Headers still to do, by normalized path: how it is written, and its cards.
    let mut open: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for (rel, mut cids) in by_header {
        let mname = header_mod_name(&rel);
        cids.retain(|id| crate::cards::state(&status, id) != "done");
        let draft = cpp_out_dir.join(format!("{mname}.rs"));
        if cids.is_empty() || (trial.is_some() && cids.iter().all(|id| status[id]["state"] == "partial"))
            || reusable(&draft, &cids, &status, keep_older)
        {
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

    let cache_dir = trial.map_or_else(|| work_dir.join(DATA).join("cpp-ast"), Path::to_owned);
    let evidence_dir = work_dir.join(DATA).join("cpp-checks");
    let comparing = trial.is_none().then_some(evidence_dir.as_path());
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
                let flags = flags_of(&rel)?;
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
                            .spawn(|| analyze(unit, &files, &clang_pp_exe, &source_root, &cache_dir, comparing, limit))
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
                        result = analyze(unit, &files, &clang_pp_exe, &source_root, &cache_dir, comparing, larger);
                    }
                }
                // The unit's own cards first, then the headers it showed.
                let mut pieces = Vec::new();
                match result {
                    Ok(d) => {
                        hits += usize::from(d.hit);
                        alternate += usize::from(d.android_ast);
                        let file = versions_dir.join(format!("{}.json", mod_name_for_rel(&unit.rel)));
                        let mut made = gather::Made { versions: d.versions, needs: d.needs };
                        // A turn for headers alone leaves out what the file itself needs.
                        if !unit.main && let Some(old) = fs::read(&file).ok().and_then(|b| serde_json::from_slice::<gather::Made>(&b).ok()) {
                            made.needs.extend(old.needs);
                        }
                        write_text(&file, &serde_json::to_string(&made).map_err(|e| e.to_string())?)?;
                        if unit.main {
                            let own = Header { rel: unit.rel.clone(), checks: d.checks, unchecked: d.android_ast, templates: false, items: d.items, deferred: d.deferred, funcs: d.funcs, code: d.code };
                            pieces.push((mod_name_for_rel(&unit.rel), unit.cids.clone(), d.android_ast, false, Ok(own)));
                        }
                        for h in d.headers {
                            let key = headers::norm(&h.rel);
                            // This file can be drafted again without the header, which stays as it is.
                            let keep = |name: String| {
                                let needs = gather::used(&made.needs, &h.code);
                                serde_json::to_string(&gather::Made { versions: vec![], needs }).map_err(|e| e.to_string()).and_then(|t| write_text(&versions_dir.join(format!("{name}.json")), &t))
                            };
                            if let Some((rel, cids)) = parts.get(&key) {
                                if h.items > most.get(&key).copied().unwrap_or(0) {
                                    most.insert(key, h.items);
                                    keep(mod_name_for_rel(rel))?;
                                    pieces.push((mod_name_for_rel(rel), cids.clone(), d.android_ast, true, Ok(h)));
                                }
                                continue;
                            }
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
                                keep(header_mod_name(&rel))?;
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
                        let target = if arm64 {"Android ARM64 analysis only"} else if android_ast {"Android x86_64 analysis only"} else {"Windows x86_64"};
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

    for (_, cids) in parts.iter().filter(|(key, _)| !most.contains_key(*key)).map(|(_, p)| p) {
        for id in cids {
            status[id] = json!({"state": "blocked", "reason": "no file that takes it in shows anything of it"});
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

    let keep = work_dir.join(DATA).join("cpp-gaps");
    compile::restore(port_dir, &keep)?;
    gather::gather(&cpp_out_dir, &versions_dir, &mut modules)?;
    write_modules(&cpp_out_dir, &modules)?;
    let lib_rs = port_dir.join("src").join("lib.rs");
    if lib_rs.is_file() {
        let existing = fs::read_to_string(&lib_rs).unwrap_or_default();
        if !existing.contains("pub mod cpp;") {
            write_text(&lib_rs, &format!("{existing}\npub mod cpp;\n"))?;
        }
    }

    save(work_dir, &status)?;
    let compiled = match compile::compile(port_dir, Some(&keep)) {
        Ok(found) => {
            write_whole(&work_dir.join(DATA).join("cpp-compile.json"), &serde_json::to_string_pretty(&found).map_err(|e| e.to_string())?)?;
            let broken: BTreeSet<String> = found["not_rust"].as_array().into_iter().flatten()
                .map(|f| format!("src/{}", f.as_str().unwrap_or_default())).collect();
            for card in status.as_object_mut().into_iter().flat_map(|s| s.values_mut()).filter(|c| c["file"].is_string()) {
                if broken.contains(text(card, "file")) {
                    card["not_rust"] = json!(true);
                } else if let Some(card) = card.as_object_mut() {
                    card.remove("not_rust");
                }
            }
            save(work_dir, &status)?;
            println!("  [cpp] all drafts compiled together: {} errors, {} of {} files are not valid Rust yet, {} files left out", found["errors"], found["files_not_rust"], found["drafts"], found["left_out"]);
            compile::told(&found, 15)
        }
        Err(e) => format!("- Not compiled: {}\n", brief(&e)),
    };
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
            "checked":checked,"matched":matched,"alternate":alternate,"compiled":compiled,
        })
        .to_string(),
    );

    Ok(format!(
        "C++ run finished: {ok_tus} TU(s) drafted ({skipped_done} reused), {blocked_tus} blocked, {boundary_skipped} external boundary skipped; \
         {ok_headers} header(s) drafted, {blocked_headers} blocked; \
         {drafted_items} items drafted, {deferred_items} deferred, {discovered_funcs} functions harness-ready, {hits} cache hits, peak {peak_workers} workers."
    ))
}

#[test]
fn drafts_that_are_no_rust_get_another_turn() {
    let card = json!({"verifier": DRAFTER, "checks_failed": 0});
    assert!(!again(&card));
    for (key, value) in [("not_rust", json!(true)), ("checks_failed", json!(1)), ("verifier", json!(DRAFTER - 1))] {
        let mut other = card.clone();
        other[key] = value;
        assert!(again(&other), "{key}");
    }
}

#[test]
fn reads_past_a_stop_that_a_header_sets() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("guard.h"), "#pragma once\r\n#if defined(_MSC_VER) && defined(__clang__)\r\n#  error \"Unsupported\"\r\n#endif\r\nunsigned size();\r\n").unwrap();
    fs::write(root.join("a.cpp"), "#include \"guard.h\"\nunsigned twice() { return size() * 2; }\n").unwrap();
    let clang = clang_pp().unwrap();
    let mut flags = listing::cpp_target_flags(&clang);
    let said = listing::dump_cpp_ast(&clang, &flags, &root.join("a.cpp"), root).unwrap_err();
    flags.extend(past_stops(&said, root, &root.join("overlay")).unwrap().expect("all errors are stops"));
    let raw = listing::dump_cpp_ast(&clang, &flags, &root.join("a.cpp"), root).unwrap();
    let arena = bumpalo::Bump::new();
    let tree = ast::read(arena.alloc_slice_copy(&raw), &arena).unwrap();
    let size = ast::walk(tree).find(|n| n.name() == "size").unwrap();
    assert!(size.loc.file.ends_with("guard.h") && size.loc.line == 5, "{:?}", size.loc);
    assert!(fs::read_to_string(root.join("guard.h")).unwrap().contains("error"));
    assert!(past_stops("a.cpp:2:1: error: unknown type name 'X'", root, root).unwrap().is_none());
}
