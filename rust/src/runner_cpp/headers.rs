//! Headers have no compile command of their own. Each one is drafted from a
//! configured `.cpp` that includes it, so it is read with real flags and macros.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;

use crate::cmake_graph::CompileUnit;

pub(super) const EXTS: [&str; 6] = [".h", ".hpp", ".hh", ".hxx", ".inc", ".ipp"];
/// How many including files may be tried before a header is set aside.
pub(super) const TRIES: usize = 3;

/// `/` slashes, no `.` or `..`, lower case: Clang spells the same header in many ways.
pub(super) fn norm(path: &str) -> String {
    let slashed = path.replace('\\', "/").to_lowercase();
    let slashed = slashed.strip_prefix("//?/").unwrap_or(&slashed);
    let mut out: Vec<&str> = Vec::new();
    for (i, part) in slashed.split('/').enumerate() {
        match part {
            "" if i > 0 => {}
            "." => {}
            ".." if out.last().is_some_and(|p| !p.is_empty() && *p != "..") => {
                out.pop();
            }
            _ => out.push(part),
        }
    }
    out.join("/")
}

pub(super) fn included(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter_map(|line| {
        let rest = line.trim_start().strip_prefix('#')?.trim_start().strip_prefix("include")?.trim_start();
        let end = match rest.chars().next()? {
            '"' => '"',
            '<' => '>',
            _ => return None,
        };
        rest[1..].split_once(end).map(|(name, _)| name)
    })
}

/// Which project files each unit can reach. Conditional includes count too, so
/// this only proposes units. The syntax tree decides what was really there.
pub(super) struct Includes<'a> {
    root: String,
    files: BTreeSet<String>,
    read: Box<dyn Fn(&str) -> String + 'a>,
    seen: HashMap<String, Vec<String>>,
}

impl<'a> Includes<'a> {
    pub(super) fn new(root: &Path, files: impl Iterator<Item = String>, read: impl Fn(&str) -> String + 'a) -> Self {
        Self { root: norm(&root.to_string_lossy()), files: files.map(|f| norm(&f)).collect(), read: Box::new(read), seen: HashMap::new() }
    }

    pub(super) fn reached(&mut self, rel: &str, unit: &CompileUnit) -> BTreeSet<String> {
        let prefix = format!("{}/", self.root);
        let dirs: Vec<String> = unit
            .includes
            .iter()
            .filter_map(|d| {
                let d = norm(&d.to_string_lossy());
                if d == self.root { Some(String::new()) } else { d.strip_prefix(&prefix).map(|d| format!("{d}/")) }
            })
            .collect();
        let start = norm(rel);
        let mut queue = VecDeque::from([start.clone()]);
        let mut found = BTreeSet::new();
        while let Some(file) = queue.pop_front() {
            if !self.seen.contains_key(&file) {
                let names = included(&(self.read)(&file)).map(str::to_owned).collect();
                self.seen.insert(file.clone(), names);
            }
            let here = file.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"));
            for name in &self.seen[&file] {
                let hit = std::iter::once(&here).chain(&dirs).map(|d| norm(&format!("{d}{name}"))).find(|p| self.files.contains(p));
                if let Some(p) = hit
                    && p != start
                    && found.insert(p.clone())
                {
                    queue.push_back(p);
                }
            }
        }
        found
    }
}

/// Chooses one including unit per header. Units that are analyzed anyway come first,
/// then the `.cpp` of the same name, then the unit with the fewest includes: large
/// syntax trees are what runs out of memory.
pub(super) fn assign(
    headers: &BTreeSet<String>,
    reach: &BTreeMap<String, BTreeSet<String>>,
    pending: &BTreeSet<String>,
    tried: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, Vec<String>> {
    let stem = |p: &str| p.rsplit('/').next().and_then(|f| f.split('.').next()).unwrap_or("").to_owned();
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut busy = pending.clone();
    for header in headers {
        let best = reach
            .iter()
            .filter(|(unit, found)| found.contains(header) && !tried.get(header).is_some_and(|t| t.contains(*unit)))
            .min_by_key(|(unit, found)| (!busy.contains(*unit), stem(unit) != stem(header), found.len()));
        if let Some((unit, _)) = best {
            busy.insert(unit.clone());
            out.entry(unit.clone()).or_default().push(header.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_of_one_file_are_equal() {
        assert_eq!(norm(r"C:\A\src/core/../common/./X.h"), "c:/a/src/common/x.h");
        assert_eq!(norm(r"\\?\C:\a\b.h"), "c:/a/b.h");
        assert_eq!(norm("../x.h"), "../x.h");
    }

    #[test]
    fn follows_nested_includes_and_picks_units_that_run_anyway() {
        let text = |f: &str| match f {
            "src/a.cpp" => "#include \"a.h\"\n",
            "src/b.cpp" => "  # include <lib/b.h>\n#include <vector>\n",
            "src/a.h" => "#pragma once\n#include \"../lib/b.h\"\n",
            _ => "",
        }.to_owned();
        let files = ["src/a.h", "lib/b.h", "lib/unused.h"].map(str::to_owned);
        let mut inc = Includes::new(Path::new("C:/p"), files.into_iter(), text);
        let unit = CompileUnit {
            file: String::new(), directory: "C:/p".into(), compiler: String::new(), args: vec![], defines: vec![],
            includes: vec!["C:/p".into()], std: None, is_cpp: true,
        };
        let reach: BTreeMap<_, _> = ["src/a.cpp", "src/b.cpp"].map(|u| (u.to_owned(), inc.reached(u, &unit))).into();
        assert_eq!(reach["src/a.cpp"].len(), 2);
        assert_eq!(reach["src/b.cpp"], BTreeSet::from(["lib/b.h".to_owned()]));

        let headers = BTreeSet::from(["src/a.h".to_owned(), "lib/b.h".to_owned(), "lib/unused.h".to_owned()]);
        let none = BTreeMap::new();
        // b.cpp has the matching name and the smaller tree.
        let got = assign(&headers, &reach, &BTreeSet::new(), &none);
        assert_eq!(got["src/b.cpp"], ["lib/b.h"]);
        assert_eq!(got["src/a.cpp"], ["src/a.h"]);
        // a.cpp runs anyway, so b.cpp is not analyzed only for a header.
        let got = assign(&headers, &reach, &BTreeSet::from(["src/a.cpp".to_owned()]), &none);
        assert_eq!(got.len(), 1);
        // A unit that failed is not tried again.
        let tried = BTreeMap::from([("lib/b.h".to_owned(), BTreeSet::from(["src/b.cpp".to_owned()]))]);
        let got = assign(&headers, &reach, &BTreeSet::new(), &tried);
        assert_eq!(got["src/a.cpp"], ["lib/b.h", "src/a.h"]);
    }
}
