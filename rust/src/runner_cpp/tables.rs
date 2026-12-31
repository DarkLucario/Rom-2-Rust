//! The values of long tables. Clang's listing of a whole file leaves them out (see `listing::lean`): a few of them can
//! be most of it. For the tables of the files that are drafted, clang lists only those, and they take their place again.
use super::cache;
use crate::{
    ast::{self, N},
    bytes::hex,
    leash::{Out, Program},
};
use bumpalo::Bump;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    path::Path,
    time::Duration,
};

/// A longer listing is not worth its memory: such a table stays left out, and the report says so.
const LONGEST: usize = 400 << 20;

/// Where clang ran, and what is kept of it.
pub(super) struct From<'b> {
    pub clang: &'b Path,
    pub flags: &'b [OsString],
    pub source: &'b Path,
    pub root: &'b Path,
    pub cache: &'b Path,
    /// What the listing of the whole file is known by.
    pub unit: &'b str,
}

fn is_left_out(n: N<'_>) -> bool {
    n.kind == "VarDecl" && n.inner().iter().any(|k| k.kind == "LeftOut")
}

/// The tree with the long tables of these files filled in.
pub(super) fn fill<'a>(tree: N<'a>, drafted: &dyn Fn(&str) -> bool, from: &From<'_>, arena: &'a Bump) -> N<'a> {
    let mut wanted: Vec<N<'a>> = ast::walk(tree).filter(|n| is_left_out(n)).collect();
    if wanted.iter().any(|n| !drafted(n.loc.file)) {
        // Of a library only what these files use.
        let ids: HashSet<&str> = wanted.iter().map(|n| n.id).collect();
        let used: HashSet<&str> = ast::walk(tree).filter(|n| n.kind == "DeclRefExpr" && drafted(n.begin.file)).filter_map(|n| n.refers()).map(|r| r.id).filter(|id| ids.contains(id)).collect();
        wanted.retain(|n| drafted(n.loc.file) || used.contains(n.id));
    }
    if wanted.is_empty() {
        return tree;
    }
    // Every run of clang gives other numbers to the declarations. Those that a table names are found again by what they are.
    let mut same: HashMap<(&str, &str, &str), Option<&'a str>> = HashMap::new();
    for n in ast::walk(tree).filter(|n| n.kind.ends_with("Decl") && !n.id.is_empty() && !n.name().is_empty() && n.previous.is_empty()) {
        same.entry((n.kind, n.name(), n.qual)).and_modify(|old| if *old != Some(n.id) { *old = None }).or_insert(Some(n.id));
    }
    let mut values: HashMap<&'a str, Vec<N<'a>>> = HashMap::new();
    let names: HashSet<&str> = wanted.iter().map(|n| n.name()).collect();
    for name in names {
        let Some(text) = listed(name, from) else { continue };
        let text = arena.alloc_slice_copy(&text);
        for part in parts(text) {
            let Ok(found) = ast::read(part, arena) else { continue };
            let place = |n: N<'_>| (n.loc.line, n.loc.offset);
            let mut at = wanted.iter().filter(|w| w.name() == found.name() && w.kind == found.kind && place(w) == place(found) && w.qual == found.qual);
            let Some(to) = at.next().filter(|_| at.next().is_none()) else { continue };
            if let Some(all) = found.inner().iter().map(|k| renumbered(k, &same, arena)).collect() {
                values.insert(to.id, all);
            }
        }
    }
    filled(tree, &values, arena).unwrap_or(tree)
}

/// What clang lists of the declarations with this name. Kept, as the tree itself is.
fn listed(name: &str, from: &From<'_>) -> Option<Vec<u8>> {
    let mut hash = Sha256::new();
    hash.update(from.unit);
    hash.update(name);
    let file = from.cache.join(format!("{}.table.ast.gz", hex(&hash.finalize())));
    if let Some(kept) = cache::load(&file) {
        return Some(kept);
    }
    let done = Program::new(from.clang)
        .args(["-x", "c++"])
        .args(from.flags)
        .args(["-fsyntax-only", "-Xclang", "-ast-dump=json", "-Xclang"])
        .args([format!("-ast-dump-filter={name}")])
        .args([from.source])
        .folder(from.root)
        .out(Out::Kept)
        .at_most(Duration::from_secs(120))
        .run()
        .ok()?;
    if done.code != 0 || done.out.is_empty() || done.out.len() > LONGEST {
        return None;
    }
    let _ = cache::store(&file, &done.out);
    Some(done.out)
}

/// Clang writes one tree after another. Each begins and ends at the start of a line.
fn parts(text: &[u8]) -> Vec<&[u8]> {
    let (mut all, mut from) = (Vec::new(), None);
    let mut at = 0;
    for line in text.split_inclusive(|c| *c == b'\n') {
        match (line[0], from) {
            (b'{', None) => from = Some(at),
            (b'}', Some(begin)) => {
                all.push(&text[begin..=at]);
                from = None;
            }
            _ => {}
        }
        at += line.len();
    }
    all
}

/// None when a declaration that it names is not clear.
fn renumbered<'a>(n: N<'a>, same: &HashMap<(&str, &str, &str), Option<&'a str>>, arena: &'a Bump) -> Option<N<'a>> {
    let mut parts: Vec<(&'a str, Vec<N<'a>>)> = Vec::new();
    for (name, _, _) in n.names {
        let kids = n.part(name).iter().map(|k| {
            if *name != "referencedDecl" {
                return renumbered(k, same, arena);
            }
            let mut new = k.with(arena, &[]);
            new.id = (*same.get(&(k.kind, k.name(), k.qual))?)?;
            Some(&*arena.alloc(new))
        }).collect::<Option<Vec<_>>>()?;
        parts.push((name, kids));
    }
    let parts: Vec<(&'a str, &[N<'a>])> = parts.iter().map(|(name, kids)| (*name, kids.as_slice())).collect();
    Some(arena.alloc(n.with(arena, &parts)))
}

/// None when nothing below it changes.
fn filled<'a>(n: N<'a>, values: &HashMap<&'a str, Vec<N<'a>>>, arena: &'a Bump) -> Option<N<'a>> {
    let own = values.get(n.id).filter(|_| is_left_out(n));
    let mut parts: Vec<(&'a str, Vec<N<'a>>)> = Vec::new();
    let mut other = own.is_some();
    for (name, _, _) in n.names {
        let kids = match own {
            Some(all) if *name == "inner" => all.clone(),
            _ => n.part(name).iter().map(|k| filled(k, values, arena).inspect(|_| other = true).unwrap_or(k)).collect(),
        };
        parts.push((name, kids));
    }
    let parts: Vec<(&'a str, &[N<'a>])> = parts.iter().map(|(name, kids)| (*name, kids.as_slice())).collect();
    other.then(|| &*arena.alloc(n.with(arena, &parts)))
}

#[test]
fn long_tables_get_their_values_back() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("unit.cpp");
    let lines: String = (0..900).map(|i| format!("{{{}, {i}}},", if i % 3 == 0 { "one" } else { "two" })).collect();
    std::fs::write(&src, format!("struct Op {{ int (*does)(int); unsigned flags; }};\nint one(int a);\nint one(int a) {{ return a; }}\nint two(int a) {{ return a + 1; }}\nstatic Op ops[] = {{{lines}}};\nint run(int n) {{ return ops[n].does(n); }}\n")).unwrap();
    let clang = crate::common::clang_pp().unwrap();
    let raw = crate::listing::dump_cpp_ast(&clang, &[], &src, tmp.path()).unwrap();
    let arena = Bump::new();
    let tree = ast::read(&raw, &arena).unwrap();
    let left = |tree| ast::walk(tree).filter(|n| is_left_out(n)).count();
    assert_eq!(left(tree), 1, "the table is long enough to be left out");
    let from = From { clang: &clang, flags: &[], source: &src, root: tmp.path(), cache: tmp.path(), unit: "test" };
    assert_eq!(left(fill(tree, &|_| false, &from, &arena)), 1);
    for _ in 0..2 { // the second time from what was kept
        let whole = fill(tree, &|_| true, &from, &arena);
        assert_eq!(left(whole), 0);
        let table = ast::walk(whole).find(|n| n.kind == "VarDecl" && n.name() == "ops").unwrap();
        let said: Vec<&str> = ast::walk(table).filter(|n| n.kind == "DeclRefExpr").filter_map(|n| n.refers()).map(|r| r.id).collect();
        assert_eq!(said.len(), 900);
        let id = |name| ast::walk(tree).find(|n| n.kind == "FunctionDecl" && n.name() == name).unwrap().id;
        assert_eq!((said[0], said[1]), (id("one"), id("two")));
    }
}
