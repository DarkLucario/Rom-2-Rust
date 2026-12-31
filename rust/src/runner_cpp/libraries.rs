//! A small library that is only headers is translated along with the project: its source is there, and a
//! copy of what it does, written by hand, would only be right for that one library.
//!
//! What stands under `externals/` and the like is read as the outside, of which only the names count. So the
//! headers that the project takes in get a copy in `own-libraries/`, and the units that need them look there first.
use super::*;

/// Longer ones are no small matter any more, and mostly have a crate that does the same.
const LINES: usize = 5000;
const OWN: &str = "own-libraries";
const OUTSIDE: [&str; 5] = ["externals", "extern", "external", "submodules", "third_party"];

/// `externals/tiny/include` is of `externals/tiny`.
fn library(dir: &str) -> Option<String> {
    let parts: Vec<&str> = dir.split('/').collect();
    let at = parts.iter().position(|p| OUTSIDE.contains(p))?;
    (parts.len() > at + 1).then(|| parts[..at + 2].join("/"))
}

fn all_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for f in fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()) {
        if f.is_dir() { all_files(&f, out) } else { out.push(f) }
    }
}

fn stem(f: &Path) -> String {
    f.file_stem().unwrap_or_default().to_string_lossy().to_lowercase()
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
    for dir in dirs {
        let Some(lib) = library(&dir) else { continue };
        if graph.units.iter().any(|u| headers::norm(&u.file).starts_with(&format!("{lib}/"))) {
            continue; // it has code of its own that the build compiles
        }
        let (mut there, mut whole) = (Vec::new(), Vec::new());
        all_files(&root.join(&dir), &mut there);
        there.retain(|f| headers::EXTS.contains(&ending(f).as_str()));
        if there.iter().map(|f| fs::read(f).map_or(0, |t| t.iter().filter(|b| **b == b'\n').count())).sum::<usize>() > LINES {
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
    let there: BTreeSet<String> = crate::cards::cards(data).iter().map(|c| text(c, "file").to_owned()).collect();
    let mut new = Vec::new();
    for (dir, (to, headers)) in &taken {
        for (h, outside) in headers {
            let (from, file) = (root.join(dir).join(h), format!("{to}/{h}"));
            let whole = fs::read(&from).map_err(|e| format!("{}: {e}", from.display()))?;
            let at = root.join(&file);
            if !fs::read(&at).is_ok_and(|t| t == whole) {
                fs::create_dir_all(at.parent().unwrap_or(root)).map_err(|e| e.to_string())?;
                fs::write(&at, &whole).map_err(|e| format!("{}: {e}", at.display()))?;
            }
            if !outside && !there.contains(&file) {
                let whole = String::from_utf8_lossy(&whole).replace("\r\n", "\n");
                let lines: Vec<&str> = whole.lines().collect();
                let id = format!("{}-001", file.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect::<String>());
                let mut card = crate::split::card(&id, &file, &lines, 1, lines.len().max(1), usize::MAX, false).0;
                card["group"] = json!(id);
                new.push(card);
            }
        }
    }
    let count = new.len();
    if let Some(all) = data["cards"].as_array_mut() {
        all.extend(new);
    }
    // Only the units that need them read other files than before: a tree that was read stays good for all others.
    let all = files.iter().cloned().chain(taken.values().flat_map(|(to, hs)| hs.iter().map(move |(h, _)| format!("{to}/{h}"))));
    let mut includes = headers::Includes::new(root, all, read);
    for i in mine {
        let mut with = graph.units[i].clone();
        with.includes = with.includes.iter().flat_map(|d| {
            let rel = headers::norm(&d.to_string_lossy()).strip_prefix(&base).map(str::to_owned);
            let own = rel.and_then(|r| taken.get(&r)).map(|(to, _)| root.join(to));
            own.into_iter().chain([d.clone()])
        }).collect();
        if with.includes.len() > graph.units[i].includes.len() && includes.reached(&with.file, &with).iter().any(|f| f.starts_with(OWN)) {
            graph.units[i] = with;
        }
    }
    Ok(count)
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
