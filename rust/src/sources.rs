//! What can be learned from a C program's source files without compiling them.
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use indexmap::{IndexMap, IndexSet};
use regex::Regex;

use crate::common::{Res, any_text};

const SKIP: [&str; 7] = [".git", "build", "tools", "test", "tests", "target", "node_modules"];

/// Files with these endings below the folder: those of a folder come before those of the folders in it.
pub fn files(root: &Path, ends: &[&str]) -> Vec<PathBuf> {
    let (mut dirs, mut names) = (vec![], vec![]);
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            dirs.push(name);
        } else if !(kind.is_symlink() && e.path().is_dir()) {
            names.push(name);
        }
    }
    names.sort();
    dirs.sort();
    let mut out: Vec<PathBuf> = names.iter().filter(|n| ends.iter().any(|e| n.ends_with(e))).map(|n| root.join(n)).collect();
    dirs.iter().filter(|d| !SKIP.contains(&d.as_str())).for_each(|d| out.extend(files(&root.join(d), ends)));
    out
}

/// The path below the folder, with "/".
pub fn below(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

/// Each project is read once.
struct Once<K, V>(LazyLock<Mutex<HashMap<K, Arc<V>>>>);

impl<K: Hash + Eq, V> Once<K, V> {
    fn get(&self, key: K, make: impl FnOnce() -> Res<V>) -> Res<Arc<V>> {
        if let Some(known) = self.0.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
            return Ok(known.clone());
        }
        let new = Arc::new(make()?);
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(key, new.clone());
        Ok(new)
    }
}

/// "a/b/../c.h" as "a/c.h".
fn normal(path: &str) -> String {
    let mut out: Vec<&str> = vec![];
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." if out.last().is_some_and(|x| *x != "..") => { out.pop(); }
            _ => out.push(part),
        }
    }
    if out.is_empty() { ".".into() } else { out.join("/") }
}

type Includers = IndexMap<String, Vec<String>>;

/// Who includes each file.
fn includers(root: &Path) -> Res<Arc<Includers>> {
    static KNOWN: Once<PathBuf, Includers> = Once(LazyLock::new(Default::default));
    static INCLUDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^\s*(?:#\s*|\.)include\s+"([^"]+)""#).unwrap());
    KNOWN.get(root.into(), || {
        let files: Vec<String> = files(root, &[".c", ".h", ".inc", ".s"]).iter().map(|p| below(p, root)).collect();
        let known: HashSet<&str> = files.iter().map(String::as_str).collect();
        let last = |p: &str| p.rsplit('/').next().unwrap_or(p).to_owned();
        let (mut by_end, mut out): (HashMap<String, Vec<&str>>, Includers) = Default::default();
        files.iter().for_each(|p| by_end.entry(last(p)).or_default().push(p));
        for p in &files {
            for m in INCLUDE.captures_iter(&any_text(&root.join(p))?) {
                let n = &m[1];
                let beside = if n.starts_with(['/', '\\']) || n.as_bytes().get(1) == Some(&b':') { n.replace('\\', "/") } else { normal(&format!("{}/{n}", p.rsplit_once('/').map_or("", |x| x.0))) };
                let tries = [beside, format!("include/{n}"), n.to_owned()]; // as the compiler looks for it
                let mut short = n;
                while let Some(rest) = short.strip_prefix("./").or_else(|| short.strip_prefix("../")) {
                    short = rest;
                }
                let names: Vec<String> = match tries.into_iter().find(|x| known.contains(x.as_str())) {
                    Some(found) => vec![found],
                    None => by_end.get(&last(short)).into_iter().flatten().filter(|x| **x == short || x.ends_with(&format!("/{short}"))).map(|x| x.to_string()).collect(),
                };
                names.into_iter().for_each(|name| out.entry(name).or_default().push(p.clone()));
            }
        }
        Ok(out)
    })
}

/// The files that get compiled and contain this one, nearest first.
pub fn users(root: &Path, file: &str) -> Res<Arc<Vec<String>>> {
    static KNOWN: Once<(PathBuf, String), Vec<String>> = Once(LazyLock::new(Default::default));
    KNOWN.get((root.into(), file.into()), || {
        if file.ends_with(".c") || file.ends_with(".s") {
            return Ok(vec![file.to_owned()]);
        }
        let (ends, by): (&[&str], _) = (if file.ends_with(".h") { &[".c"] } else { &[".s", ".c"] }, includers(root)?);
        let (mut todo, mut seen, mut out) = (VecDeque::from([file.to_owned()]), HashSet::new(), vec![]);
        while let Some(next) = todo.pop_front() {
            for other in by.get(&next).into_iter().flatten() {
                if seen.insert(other.clone()) {
                    if ends.iter().any(|e| other.ends_with(e)) { out.push(other.clone()) } else { todo.push_back(other.clone()) }
                }
            }
        }
        Ok(out)
    })
}

/// Assembly files of the program itself.
pub fn assembly(root: &Path) -> Vec<String> {
    let mut out: Vec<String> = files(root, &[".s"]).iter().map(|p| below(p, root)).collect();
    out.sort();
    out
}

/// Private (static) variables whose name is used in more than one file. Each needs a name of its own in the Rust port.
pub fn private_names(root: &Path) -> Res<Arc<IndexSet<String>>> {
    static KNOWN: Once<PathBuf, IndexSet<String>> = Once(LazyLock::new(Default::default));
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(?:[A-Z_]+ )?static\b[^\n;(){}=]*?\b(\w+)\s*(?:\[[^\n;=]*)?(?:=|;)").unwrap());
    KNOWN.get(root.into(), || {
        let mut seen: IndexMap<String, IndexSet<PathBuf>> = IndexMap::new();
        for p in files(root, &[".c", ".h"]) {
            for m in PRIVATE.captures_iter(&any_text(&p)?) {
                seen.entry(m[1].to_owned()).or_default().insert(p.clone());
            }
        }
        Ok(seen.into_iter().filter(|x| x.1.len() > 1).map(|x| x.0).collect())
    })
}
