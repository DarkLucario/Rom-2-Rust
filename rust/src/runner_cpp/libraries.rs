//! A small library that is only headers is translated along with the project: its source is there, and a
//! copy of what it does, written by hand, would only be right for that one library.
//!
//! What stands under `externals/` and the like is read as the outside, of which only the names count. So the
//! headers that the project takes in get a copy in `own-libraries/`, and the units that need them look there first.
//!
//! One with code of its own goes along too, when what the build compiles of it is not much: all those files get a
//! copy, and their units are compiled like the project's own. C keeps its name before the ending: `list.c.cpp`.
use super::*;

/// Longer ones are no small matter any more, and mostly have a crate that does the same.
const LINES: usize = 5000;
/// As much code of a library can go along with the project.
const CODE: usize = 40_000;
/// What these do stands in Rust in the runtime.
const REPLACED: [&str; 3] = ["boost", "fmt", "xxhash"];
/// The ending of C among files of C++.
const C: &str = ".c.cpp";
const OWN: &str = "own-libraries";
const OUTSIDE: [&str; 5] = ["externals", "extern", "external", "submodules", "third_party"];

/// `externals/tiny/include` is of `externals/tiny`.
fn library(dir: &str) -> Option<String> {
    let parts: Vec<&str> = dir.split('/').collect();
    let at = parts.iter().position(|p| OUTSIDE.contains(p))?;
    // Keep native JIT dependencies in their original include directories.
    let name = parts.get(at + 1)?;
    (!cpp_boundaries::JIT_LIBS.contains(name)).then(|| parts[..at + 2].join("/"))
}

fn all_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for f in fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()) {
        if f.is_dir() { all_files(&f, out) } else { out.push(f) }
    }
}

fn stem(f: &Path) -> String {
    f.file_stem().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// The flags of a unit as this Clang can read them. C in a library gets `-x c` and nothing that only C++ knows.
pub(super) fn as_said(rel: &str, flags: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let c = rel.starts_with(OWN) && rel.ends_with(C);
    // An older Clang has not all that the newest C++ of Microsoft's library asks for.
    let old = flags.iter().any(|f| f == listing::CPP_CLANG_STL_COMPAT[0]);
    let mut out: Vec<std::ffi::OsString> = Vec::new();
    let mut all = flags.into_iter().peekable();
    while let Some(f) = all.next() {
        let said = f.to_string_lossy().into_owned();
        if c && said == "-include" && all.peek().is_some_and(|n| n == "string") {
            all.next();
        } else if c && (said.starts_with("-std=") || said == "-fexceptions") {
        } else if old && said == "-std=c++23" {
            out.push("-std=c++20".into());
        } else if said.strip_prefix("-D").is_none_or(|d| d.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')) {
            // `add_definitions(/O2)` is a flag that CMake takes for a name.
            out.push(f);
        }
    }
    if c {
        out.extend(["-x", "c", "-std=gnu17"].map(Into::into));
    }
    out
}

/// The libraries with code of their own that go along: their folder, and the files with their place in the copy.
fn with_code(graph: &cmake_graph::CmakeGraph, root: &Path, dirs: &BTreeSet<String>, named: &BTreeSet<String>) -> BTreeMap<String, BTreeMap<String, String>> {
    let read = |rel: &str| fs::read(root.join(rel)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let base = format!("{}/", headers::norm(&root.to_string_lossy()));
    let mut found = BTreeMap::new();
    for lib in dirs.iter().filter_map(|d| library(d)).collect::<BTreeSet<_>>() {
        let name = lib.rsplit('/').next().unwrap_or_default();
        let units: Vec<_> = graph.units.iter().filter(|u| headers::norm(&u.file).starts_with(&format!("{lib}/"))).collect();
        let mut lines = 0;
        if units.is_empty() || REPLACED.contains(&name) || units.iter().any(|u| {
            lines += read(&u.file).lines().count();
            lines > CODE
        }) {
            continue;
        }
        let mut whole = Vec::new();
        all_files(&root.join(&lib), &mut whole);
        let whole: BTreeMap<String, String> = whole.iter().filter_map(|f| f.strip_prefix(root).ok()).map(|f| f.to_string_lossy().replace('\\', "/")).map(|f| (headers::norm(&f), f)).collect();
        // What the project takes in of it, seen from the folders where it looks.
        let mine: Vec<&String> = dirs.iter().filter(|d| library(d).as_ref() == Some(&lib)).flat_map(|d| named.iter().filter_map(|n| whole.get_key_value(&headers::norm(&format!("{d}/{n}")))).map(|(k, _)| k).collect::<Vec<_>>()).collect();
        if mine.is_empty() {
            continue;
        }
        let mut includes = headers::Includes::new(root, whole.keys().cloned(), read);
        let mut need: BTreeSet<String> = mine.iter().map(|f| (*f).clone()).collect();
        let like = cmake_graph::CompileUnit { includes: dirs.iter().filter(|d| library(d).as_ref() == Some(&lib)).map(|d| PathBuf::from(format!("{base}{d}"))).collect(), ..units[0].clone() };
        for f in mine {
            need.extend(includes.reached(f, &like));
        }
        let code: BTreeSet<String> = units.iter().map(|u| headers::norm(&u.file)).collect();
        for u in &units {
            need.extend(includes.reached(&u.file, u));
        }
        need.extend(code.iter().cloned());
        found.insert(lib.clone(), need.into_iter().filter_map(|f| {
            let real = whole.get(&f)?;
            let rel = real.get(lib.len() + 1..)?;
            let rel = if code.contains(&f) && f.ends_with(".c") { format!("{rel}.cpp") } else { rel.to_owned() };
            Some((real.clone(), format!("{OWN}/{name}/{rel}")))
        }).collect());
    }
    found
}

/// Copies those libraries, adds their headers to the cards, and lets the units find them. Gives back how many cards are new.
pub(super) fn along(data: &mut Value, graph: &mut cmake_graph::CmakeGraph, root: &Path) -> Res<usize> {
    let read = |rel: &str| fs::read(root.join(rel)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let base = format!("{}/", headers::norm(&root.to_string_lossy()));
    let files: Vec<String> = own_files(data, root).into_iter().filter(|f| !f.starts_with(OWN)).collect();
    let mine: Vec<usize> = {
        let of: BTreeSet<String> = files.iter().map(|f| headers::norm(f)).collect();
        (0..graph.units.len()).filter(|i| of.contains(&headers::norm(&graph.units[*i].file))).collect()
    };
    let named: BTreeSet<String> = files.iter().flat_map(|f| headers::included(&read(f)).map(headers::norm).collect::<Vec<_>>()).collect();
    let dirs: BTreeSet<String> = mine.iter().flat_map(|i| &graph.units[*i].includes)
        .filter_map(|d| headers::norm(&d.to_string_lossy()).strip_prefix(&base).map(str::to_owned)).collect();
    let mut taken: BTreeMap<String, (String, Vec<(String, bool)>)> = BTreeMap::new();
    for dir in dirs.iter().cloned() {
        let Some(lib) = library(&dir) else { continue };
        if graph.units.iter().any(|u| headers::norm(&u.file).starts_with(&format!("{lib}/"))) {
            continue; // it has code of its own that the build compiles
        }
        let (mut there, mut whole) = (Vec::new(), Vec::new());
        all_files(&root.join(&dir), &mut there);
        there.retain(|f| headers::EXTS.contains(&ending(f).as_str()));
        let mut lines = 0;
        if there.iter().any(|f| {
            lines += fs::read(f).map_or(0, |t| t.iter().filter(|b| **b == b'\n').count());
            lines > LINES
        }) {
            continue;
        }
        // The headers that the project takes in, and what those take in.
        let rels: BTreeMap<String, String> = there.iter().filter_map(|f| f.strip_prefix(root.join(&dir)).ok()).map(|f| f.to_string_lossy().replace('\\', "/")).map(|f| (headers::norm(&f), f)).collect();
        // A header that only announces what a file of the same name does is no use without that file.
        all_files(&root.join(&lib), &mut whole);
        let announces = |f: &str| whole.iter().any(|c| stem(c) == stem(Path::new(f)) && [".c", ".cpp", ".cc", ".cxx"].contains(&ending(c).as_str()));
        let mut todo: Vec<String> = rels.keys().filter(|f| named.contains(*f) && !announces(f)).cloned().collect();
        let mut used = BTreeSet::new();
        while let Some(f) = todo.pop() {
            if used.insert(f.clone()) {
                let here = f.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"));
                todo.extend(headers::included(&read(&format!("{dir}/{}", rels[&f]))).filter_map(|n| [format!("{here}{n}"), n.to_owned()].iter().map(|n| headers::norm(n)).find(|n| rels.contains_key(n))));
            }
        }
        if !used.is_empty() {
            let name = lib.rsplit('/').next().unwrap_or_default();
            let to = format!("{OWN}/{name}/{}", dir.strip_prefix(&lib).unwrap_or_default().trim_start_matches('/'));
            taken.insert(dir, (to.trim_end_matches('/').to_owned(), used.iter().map(|f| (rels[f].clone(), announces(f))).collect()));
        }
    }
    let with_code = with_code(graph, root, &dirs, &named);
    let there: BTreeSet<String> = crate::cards::cards(data).iter().map(|c| text(c, "file").to_owned()).collect();
    let mut new = Vec::new();
    let copies = taken.iter().flat_map(|(dir, (to, headers))| headers.iter().map(move |(h, outside)| (format!("{dir}/{h}"), format!("{to}/{h}"), *outside)))
        .chain(with_code.values().flatten().map(|(from, to)| (from.clone(), to.clone(), false)));
    for (from, file, outside) in copies {
        let from = root.join(from);
        let whole = fs::read(&from).map_err(|e| format!("{}: {e}", from.display()))?;
        let at = root.join(&file);
        if !fs::read(&at).is_ok_and(|t| t == whole) {
            fs::create_dir_all(at.parent().unwrap_or(root)).map_err(|e| e.to_string())?;
            fs::write(&at, &whole).map_err(|e| format!("{}: {e}", at.display()))?;
        }
        if !outside && !there.contains(&file) {
            let whole = String::from_utf8_lossy(&whole).replace("\r\n", "\n");
            let lines: Vec<&str> = if whole.is_empty() { vec![""] } else { whole.lines().collect() };
            let id = format!("{}-001", file.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect::<String>());
            let mut card = crate::split::card(&id, &file, &lines, 1, lines.len().max(1), usize::MAX, false).0;
            card["group"] = json!(id);
            new.push(card);
        }
    }
    let count = new.len();
    if let Some(all) = data["cards"].as_array_mut() {
        all.extend(new);
    }
    // `externals/tiny/src` is looked at in the copy, by the library itself as well.
    let moved = |d: &Path| {
        let rel = headers::norm(&d.to_string_lossy()).strip_prefix(&base).map(str::to_owned)?;
        let lib = with_code.keys().find(|l| rel == **l || rel.starts_with(&format!("{l}/")))?;
        Some(root.join(OWN).join(lib.rsplit('/').next()?).join(rel[lib.len()..].trim_start_matches('/')))
    };
    for files in with_code.values() {
        for (from, to) in files {
            if let Some(unit) = graph.units.iter_mut().find(|u| headers::norm(&u.file) == headers::norm(from)) {
                unit.file.clone_from(to);
                unit.includes = unit.includes.iter().flat_map(|d| moved(d).into_iter().chain([d.clone()])).collect();
                graph.active_lower.insert(to.to_lowercase());
            }
        }
    }
    // Only the units that need them read other files than before: a tree that was read stays good for all others.
    let all = files.iter().cloned().chain(taken.values().flat_map(|(to, hs)| hs.iter().map(move |(h, _)| format!("{to}/{h}")))).chain(with_code.values().flat_map(|f| f.values().cloned()));
    let mut includes = headers::Includes::new(root, all, read);
    for i in mine {
        let mut with = graph.units[i].clone();
        with.includes = with.includes.iter().flat_map(|d| {
            let rel = headers::norm(&d.to_string_lossy()).strip_prefix(&base).map(str::to_owned);
            let own = rel.and_then(|r| taken.get(&r)).map(|(to, _)| root.join(to)).or_else(|| moved(d));
            own.into_iter().chain([d.clone()])
        }).collect();
        if with.includes.len() > graph.units[i].includes.len() && includes.reached(&with.file, &with).iter().any(|f| f.starts_with(OWN)) {
            graph.units[i] = with;
        }
    }
    Ok(count)
}

#[test]
fn android_arm64_keeps_native_jit_dependencies_out_of_copies() {
    assert_eq!(library("externals/dynarmic/src"), None);
    assert_eq!(library("externals/oaknut/include"), None);
    assert_eq!(library("externals/tiny/src").as_deref(), Some("externals/tiny"));
}

#[test]
fn a_small_library_with_code_goes_along() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let big = "int x;\n".repeat(CODE + 1);
    for (file, text) in [
        ("src/a.cpp", "#include <tiny.h>\n#include <big.h>\n"), ("externals/tiny/include/tiny.h", "#include \"types.h\"\n"), ("externals/tiny/include/types.h", ""),
        ("externals/tiny/src/Tool.c", "#include \"inner.h\"\n#include \"tiny.h\"\n"), ("externals/tiny/src/inner.h", ""), ("externals/tiny/src/test.c", ""),
        ("externals/tiny/src/more.cpp", ""), ("externals/big/include/big.h", ""), ("externals/big/big.c", big.as_str()),
    ] {
        let at = root.join(file);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, text).unwrap();
    }
    let unit = |file: &str, dirs: &[&str]| cmake_graph::CompileUnit {
        file: file.into(), directory: root.into(), compiler: String::new(), args: vec![], defines: vec![], std: None, is_cpp: true, includes: dirs.iter().map(|d| root.join(d)).collect(),
    };
    let mut graph = cmake_graph::CmakeGraph { build_dir: root.into(), compile_commands: root.into(), active_lower: Default::default(), units: vec![
        unit("src/a.cpp", &["externals/tiny/include", "externals/big/include"]), unit("externals/tiny/src/Tool.c", &["externals/tiny/include"]),
        unit("externals/tiny/src/more.cpp", &[]), unit("externals/big/big.c", &[]),
    ] };
    let mut data = json!({"cards": [{"id": "a", "file": "src/a.cpp"}]});
    assert_eq!(along(&mut data, &mut graph, root).unwrap(), 5);
    let files: Vec<&str> = crate::cards::cards(&data).iter().skip(1).map(|c| text(c, "file")).collect();
    let tiny = |f: &str| format!("own-libraries/tiny/{f}");
    assert_eq!(files.into_iter().collect::<BTreeSet<_>>(), ["include/tiny.h", "include/types.h", "src/Tool.c.cpp", "src/inner.h", "src/more.cpp"].map(tiny).iter().map(String::as_str).collect());
    assert_eq!(graph.units[1].file, tiny("src/Tool.c.cpp"));
    assert_eq!(graph.units[3].file, "externals/big/big.c");
    assert!(graph.units[0].includes[0].ends_with("own-libraries/tiny/include"));
    let flags = as_said(&graph.units[1].file, ["-w", "-std=c++20", "-DA", "-D/O2", "-include", "string"].map(Into::into).into());
    assert_eq!(flags, ["-w", "-DA", "-x", "c", "-std=gnu17"].map(std::ffi::OsString::from));
}

#[test]
fn a_small_library_of_headers_is_translated_along() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (file, text) in [
        ("src/a.cpp", "#include \"a.h\"\n"), ("src/a.h", "#include <tiny/one.h>\n"), ("src/b.cpp", "#include <loader/gl.h>\n#include <tiny/tool.h>\n"),
        ("externals/tiny/include/tiny/one.h", "#include \"two.h\"\ninline int one() { return two(); }\n"),
        ("externals/tiny/include/tiny/two.h", "inline int two() { return 2; }\n"),
        ("externals/tiny/include/tiny/tool.h", "int tool();\n"), ("externals/tiny/src/tool.cpp", ""),
        ("externals/loader/include/loader/gl.h", "extern int gl;\n"), ("externals/loader/src/gl.c", ""),
    ] {
        let at = root.join(file);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, text).unwrap();
    }
    let unit = |file: &str| cmake_graph::CompileUnit {
        file: file.into(), directory: root.into(), compiler: String::new(), args: vec![], defines: vec![], std: None, is_cpp: true,
        includes: ["src", "externals/tiny/include", "externals/loader/include"].map(|d| root.join(d)).into(),
    };
    let new = || cmake_graph::CmakeGraph { build_dir: root.into(), compile_commands: root.into(), units: vec![unit("src/a.cpp"), unit("src/b.cpp")], active_lower: Default::default() };
    let mut data = json!({"cards": [{"id": "a", "file": "src/a.cpp"}, {"id": "h", "file": "src/a.h"}, {"id": "b", "file": "src/b.cpp"}]});
    let mut graph = new();
    assert_eq!(along(&mut data, &mut graph, root).unwrap(), 2);
    assert!(root.join("own-libraries/tiny/include/tiny/two.h").is_file());
    let files: Vec<&str> = crate::cards::cards(&data).iter().skip(3).map(|c| text(c, "file")).collect();
    assert_eq!(files, ["own-libraries/tiny/include/tiny/one.h", "own-libraries/tiny/include/tiny/two.h"]);
    assert_eq!(graph.units.iter().map(|u| u.includes.len()).collect::<Vec<_>>(), [4, 3], "only the unit that needs it");
    assert!(graph.units[0].includes[1].ends_with("own-libraries/tiny/include"));
    // A second run finds everything as it is.
    let mut graph = new();
    assert_eq!(along(&mut data, &mut graph, root).unwrap(), 0);
    assert_eq!(graph.units[0].includes.len(), 4);
}
