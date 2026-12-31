//! What no single file can write: the versions that all files together make of a header's templates,
//! and one place to look for what is declared in one file and defined in another.
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fs;
use std::path::Path;

use crate::common::{Res, write_text};
use crate::draft_cpp::{NAMESPACES, Space, Version, library::{DECLARED, GLOBAL, FIELD, Needs, OWN, UNMADE}};

const HEAD: &str = "#![allow(dead_code, unused_variables, unused_mut, unused_imports, ambiguous_glob_reexports, non_snake_case, non_camel_case_types, non_upper_case_globals, static_mut_refs, dangerous_implicit_autorefs, overflowing_literals, invalid_from_utf8_unchecked)]";

/// What one unit gives to the files that belong to no unit.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Made {
    pub versions: Vec<Version>,
    pub needs: Needs,
}

/// The items of one version. Those of an `impl` are kept one by one, since every file can add some.
#[derive(Default)]
struct Parts {
    items: Vec<(String, Vec<String>)>,
    seen: BTreeSet<(String, String)>,
}

impl Parts {
    fn add(&mut self, code: &str) {
        let mut lines = code.lines().peekable();
        while let Some(line) = lines.next() {
            if line.trim().is_empty() {
                continue;
            }
            // One item goes on until the line that closes it.
            let mut whole = vec![line];
            if !line.ends_with(['}', ';']) {
                for l in lines.by_ref() {
                    whole.push(l);
                    if l.starts_with('}') || (l.ends_with(';') && !l.starts_with(' ')) {
                        break;
                    }
                }
            }
            let Some(at) = whole.iter().position(|l| l.starts_with("impl ") && l.ends_with('{')).filter(|_| whole.len() > 2) else {
                // C++ has one item of a name, so the first stays.
                let said = whole.iter().find(|l| !l.starts_with(['#', '/'])).map_or("", |l| l);
                let said = if said.starts_with("pub ") { said.split([':', '(', '=', ';', '{']).next().unwrap_or(said).trim() } else { said };
                if self.seen.insert((String::new(), said.to_owned())) {
                    self.items.push((whole.join("\n"), Vec::new()));
                }
                continue;
            };
            let head = whole[..=at].join("\n");
            let mut one: Vec<&str> = Vec::new();
            for l in &whole[at + 1..whole.len() - 1] {
                one.push(l);
                let closed = l.len() - l.trim_start().len() == 4 && (l.ends_with('}') || l.ends_with(';'));
                if !closed {
                    continue;
                }
                let one = std::mem::take(&mut one);
                let name = one.iter().find(|l| !l.trim_start().starts_with(['#', '/'])).map_or("", |l| l).split('(').next().unwrap_or_default();
                // A file that knows what stands there is better than one that could not say it.
                let open = |i: &str| i.contains("unimplemented!(\"{}\", \"not translated yet: ");
                if !self.seen.insert((head.clone(), name.to_owned())) {
                    let text = one.join("\n");
                    let old = self.items.iter_mut().find(|i| i.0 == head).and_then(|i| i.1.iter_mut().find(|i| i.contains(&format!("{name}("))));
                    if let Some(old) = old && open(old) && !open(&text) {
                        *old = text;
                    }
                } else {
                    match self.items.iter_mut().find(|i| i.0 == head) {
                        Some(i) => i.1.push(one.join("\n")),
                        None => self.items.push((head.clone(), vec![one.join("\n")])),
                    }
                }
            }
        }
    }

    fn lines(&self) -> impl Iterator<Item = &str> {
        self.items.iter().flat_map(|(head, inside)| {
            head.lines().chain(inside.iter().flat_map(|i| i.lines())).chain((!inside.is_empty()).then_some("}")).chain(std::iter::once(""))
        })
    }
}

/// Puts the fields into the structs of libraries, and lets no name stand for itself.
fn settle(needs: &mut Needs) {
    let names = |code: &str| -> Vec<String> {
        code.split("crate::cpp::library::").skip(1).map(|r| r.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect()).collect()
    };
    let aliases: Vec<String> = needs.iter().filter(|(_, c)| c.contains("\npub type ")).map(|n| n.0.clone()).collect();
    for name in aliases {
        let (mut seen, mut todo) = (BTreeSet::new(), names(&needs[&name]));
        while let Some(at) = todo.pop() {
            if let Some(code) = needs.get(&at).filter(|c| c.contains("\npub type ")) && seen.insert(at) {
                todo.extend(names(code));
            }
        }
        if seen.contains(&name) {
            needs.insert(name.clone(), format!("/// `{name}`\n#[derive(Clone, Default)]\npub struct {name};"));
        }
    }
    let mut parts: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    needs.retain(|at, code| {
        let Some((object, _)) = at.strip_prefix(FIELD).and_then(|a| a.split_once("::")) else { return true };
        if let Some((field, value)) = code.split_once('\n') {
            parts.entry(object.to_owned()).or_default().push((field.to_owned(), value.to_owned()));
        }
        false
    });
    for (name, parts) in parts {
        if let Some(code) = needs.get_mut(&name).filter(|c| c.contains("\npub struct ")) {
            let first = code.lines().next().unwrap_or_default();
            // The parts of a union lie at one place, and only one of them gets a value.
            if parts.iter().any(|p| p.1.ends_with("\nunion")) {
                let value = parts.iter().find(|p| p.0.contains("ManuallyDrop")).map_or("unsafe { std::mem::zeroed() }".to_owned(), |p| format!("Self {{ {} }}", p.1.trim_end_matches("\nunion")));
                let fields: Vec<_> = parts.into_iter().map(|p| p.0).collect();
                *code = format!("{first}\n#[repr(C)]\npub union {name} {{\n    {}\n}}\nimpl Clone for {name} {{ fn clone(&self) -> Self {{ unsafe {{ std::ptr::read(self) }} }} }}\nimpl Default for {name} {{\n    fn default() -> Self {{ {value} }}\n}}", fields.join("\n    "));
                continue;
            }
            let (fields, values): (Vec<_>, Vec<_>) = parts.into_iter().unzip();
            *code = format!("{first}\n#[derive(Clone)]\npub struct {name} {{\n    {}\n}}\nimpl Default for {name} {{\n    fn default() -> Self {{ Self {{ {} }} }}\n}}", fields.join("\n    "), values.join(" "));
        }
    }
}

/// What `code` needs of all this, with what that needs in turn.
pub(super) fn used(needs: &Needs, code: &str) -> Needs {
    let by_last: BTreeMap<&str, Vec<&String>> = needs.keys().fold(BTreeMap::new(), |mut all, k| {
        all.entry(k.rsplit("::").next().unwrap_or(k)).or_insert_with(Vec::new).push(k);
        // The fields go with their struct.
        if let Some((object, _)) = k.strip_prefix(FIELD).and_then(|r| r.split_once("::")) {
            all.entry(object).or_insert_with(Vec::new).push(k);
        }
        all
    });
    let (mut out, mut todo) = (Needs::new(), words(code));
    while let Some(word) = todo.pop() {
        for name in by_last.get(word.as_str()).into_iter().flatten() {
            if !out.contains_key(*name) {
                todo.extend(words(&needs[*name]));
                out.insert((*name).clone(), needs[*name].clone());
            }
        }
    }
    out
}

/// The words of a piece of code.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_').map(str::to_owned).collect()
}

/// How the struct of a version stands in it.
fn struct_of(v: &Version) -> Option<String> {
    let mut lines = v.code.lines().skip_while(|l| !l.starts_with(&format!("pub struct {}", v.name)));
    let first = lines.next().filter(|l| l.ends_with('{'))?;
    Some(std::iter::once(first).chain(lines.take_while(|l| *l != "}")).collect::<Vec<_>>().join("\n"))
}

/// Each struct of a version, in all ways in which files say it, with how many do.
type Structs = BTreeMap<(String, Vec<String>, String), BTreeMap<String, usize>>;
fn structs(made: &[Made]) -> Structs {
    let mut structs = Structs::new();
    for v in made.iter().flat_map(|m| &m.versions) {
        if let Some(says) = struct_of(v) {
            *structs.entry((v.module.clone(), v.inside.clone(), v.name.clone())).or_default().entry(says).or_default() += 1;
        }
    }
    structs
}

/// One type of a library under two names, `mpl::bool_<true>` and `move_detail::bool_<true>`: a file only sees the
/// name of those headers that it takes in. What most files say goes for that struct.
fn one_name(made: &mut [Made]) {
    let all = structs(made);
    for v in made.iter_mut().flat_map(|m| &mut m.versions) {
        let Some(texts) = all.get(&(v.module.clone(), v.inside.clone(), v.name.clone())).filter(|t| t.len() > 1) else { continue };
        let (Some(own), Some((usual, _))) = (struct_of(v), texts.iter().max_by_key(|t| t.1)) else { continue };
        let (to, from) = (words(usual), words(&own));
        if own == *usual || to.len() != from.len() {
            continue;
        }
        let differ: BTreeSet<(&str, &str)> = to.iter().zip(&from).filter(|(a, b)| a != b).map(|(a, b)| (a.trim_start_matches("base_"), b.trim_start_matches("base_"))).collect();
        if differ.iter().all(|(a, b)| usual.contains(&format!("library::{a}")) && own.contains(&format!("library::{b}"))) {
            let pairs: Vec<(String, String)> = differ.iter().map(|(a, b)| ((*b).to_owned(), (*a).to_owned())).collect();
            v.code = renamed(&v.code, &pairs);
        }
    }
}

/// Versions that are the same, though two files say it differently: `Base<T, true>` and `Base<T, false>`, where
/// the library of one system can copy `T` more simply than that of another. The rarer one gets the other's name.
fn alike(made: &[Made]) -> Vec<(String, String)> {
    let structs = structs(made);
    let mut same = BTreeMap::new();
    for texts in structs.values().filter(|t| t.len() > 1) {
        let Some((usual, _)) = texts.iter().max_by_key(|t| t.1) else { continue };
        for other in texts.keys().filter(|t| *t != usual) {
            let (to, from) = (words(usual), words(other));
            if to.len() != from.len() {
                continue;
            }
            for (to, from) in to.iter().zip(&from).filter(|(a, b)| a != b) {
                let (to, from) = (to.trim_start_matches("base_"), from.trim_start_matches("base_"));
                let said = |name: &str| name.strip_suffix("_0").or(name.strip_suffix("_1")).map(str::to_owned);
                if said(to).is_some() && said(to) == said(from) {
                    same.insert(from.to_owned(), to.to_owned());
                }
            }
        }
    }
    // A file that has both means two things by them.
    let has = |m: &Made, name: &str| m.versions.iter().any(|v| v.name == name);
    same.into_iter().filter(|(from, to)| !made.iter().any(|m| has(m, from) && has(m, to))).collect()
}

/// `name` with the other's name, but not what only starts like it.
fn renamed(text: &str, same: &[(String, String)]) -> String {
    let mut text = text.to_owned();
    for (from, to) in same {
        let mut parts = text.split(from.as_str());
        let mut new = parts.next().unwrap_or_default().to_owned();
        for p in parts {
            new.push_str(if p.starts_with(|c: char| c.is_ascii_digit()) { from } else { to });
            new.push_str(p);
        }
        text = new;
    }
    text
}

/// Writes `<header>_t.rs`, `library.rs` and `names.rs`, and adds them to `modules`.
pub(super) fn gather(out: &Path, versions: &Path, modules: &mut BTreeSet<String>) -> Res<()> {
    let mut files: Vec<_> = fs::read_dir(versions).map_err(|e| e.to_string())?.flatten().map(|f| f.path()).collect();
    files.sort();
    // The same version from several files has the same types, but each file only makes the functions that it uses.
    let mut all: BTreeMap<String, BTreeMap<(Vec<String>, String), Parts>> = BTreeMap::new();
    let mut needs = Needs::new();
    let mut read = Vec::new();
    for file in files {
        read.push(crate::common::any_text(&file)?);
    }
    let mut units: Vec<Made> = read.iter().filter_map(|t| serde_json::from_str(t).ok()).collect();
    // Two names that become one can show that two others are one too.
    let mut same = Vec::new();
    for _ in 0..8 {
        let more = alike(&units);
        if more.is_empty() {
            break;
        }
        read.iter_mut().for_each(|t| *t = renamed(t, &more));
        units = read.iter().filter_map(|t| serde_json::from_str(t).ok()).collect();
        same.extend(more);
    }
    one_name(&mut units);
    if !same.is_empty() {
        for module in modules.iter() {
            let at = out.join(format!("{module}.rs"));
            if let Ok(text) = crate::common::any_text(&at) && let new = renamed(&text, &same) && new != text {
                write_text(&at, &new)?;
            }
        }
    }
    drop(read);
    for made in units {
        for (name, said) in made.needs {
            // A file that knows what a name stands for is right about it.
            match needs.entry(name) {
                Entry::Vacant(e) => { e.insert(said); }
                Entry::Occupied(mut e) if said.contains("\npub type ") && !e.get().contains("\npub type ") => { e.insert(said); }
                // Not every file sees how an object is made before it is read.
                Entry::Occupied(mut e) if e.key().starts_with(crate::draft_cpp::SAVED) && said.len() > e.get().len() => { e.insert(said); }
                Entry::Occupied(_) => {}
            }
        }
        for v in made.versions.into_iter().filter(|v| !v.code.is_empty()) {
            all.entry(v.module).or_default().entry((v.inside, v.name)).or_default().add(&v.code);
        }
    }
    // `using V128 = __m128i;` in the project: the name of the library stays, and does not stand for the other one.
    let turned: Vec<String> = needs.iter().filter_map(|(name, code)| {
        let to = code.split_once("\npub type ")?.1.split_once(" = ")?.1.trim_end_matches(';');
        let (module, rest) = to.strip_prefix("crate::cpp::")?.split_once("::")?;
        let text = fs::read_to_string(out.join(format!("{module}.rs"))).ok()?;
        text.contains(&format!("pub type {} = crate::cpp::library::{name};", rest.rsplit("::").next()?)).then(|| name.clone())
    }).collect();
    for name in turned {
        let code = format!("/// `{name}`\n#[derive(Clone, Default)]\npub struct {name};");
        needs.insert(name, code);
    }
    settle(&mut needs);
    for (at, code) in std::mem::take(&mut needs) {
        let Some(path) = at.strip_prefix(UNMADE) else {
            needs.insert(at, code);
            continue;
        };
        let parts: Vec<String> = path.split("::").map(|p| p.trim_start_matches("r#").to_owned()).collect();
        if let [module, inside @ .., name] = parts.as_slice() {
            let made = all.entry(module.clone()).or_default();
            if !made.contains_key(&(inside.to_vec(), name.clone())) {
                made.entry((inside.to_vec(), name.clone())).or_default().add(&code);
            }
        }
    }
    for (module, made) in all {
        let mut space = Space::default();
        for ((inside, _), parts) in made {
            let pad = "    ".repeat(inside.len());
            space.at(&inside).lines.extend(parts.lines().map(|l| if l.is_empty() { l.to_owned() } else { format!("{pad}{l}") }));
        }
        let mut lines = vec![
            "// The versions that the project uses of the templates in one header.".to_owned(),
            HEAD.to_owned(),
            format!("{NAMESPACES}{}", space.names().join(" ")),
            String::new(),
        ];
        space.write(0, &mut lines);
        write_text(&out.join(format!("{module}.rs")), &format!("{}\n", lines.join("\n")))?;
        modules.insert(module);
    }
    let mut texts: BTreeMap<&String, String> = modules.iter().filter(|m| !matches!(m.as_str(), "names" | "library" | "cpp_own"))
        .map(|m| (m, crate::common::any_text(&out.join(format!("{m}.rs"))).unwrap_or_default())).collect();
    let methods: BTreeSet<(String, String)> = texts.values().flat_map(|t| methods(t)).collect();
    let (items, _) = index(&texts);
    let plain = |path: &str| path.split("::").map(|p| p.trim_start_matches("r#")).collect::<Vec<_>>().join("::");
    needs.retain(|name, _| name.strip_prefix(DECLARED).is_none_or(|f| {
        let (space, item) = f.rsplit_once("::").unwrap_or(("", f));
        !items.contains_key(&(plain(space), item))
    }));
    let known: BTreeSet<String> = needs.keys().filter(|n| !n.starts_with(DECLARED)).cloned().collect();
    let declared: BTreeMap<String, String> = needs.keys().filter_map(|n| n.strip_prefix(DECLARED)).map(|f| (f.to_owned(), f.replace("::", "_").replace("r#", ""))).collect();
    // Another file knows more about it than that it is somewhere.
    needs.retain(|name, _| !name.strip_prefix(DECLARED).is_some_and(|f| known.contains(&f.replace("::", "_").replace("r#", ""))));
    let numbers = crate::draft_cpp::library::numbers(texts.iter().map(|(m, t)| (m.as_str(), t.as_str())));
    for code in needs.values_mut().filter(|c| c.contains("{ unimplemented!(\"")) {
        if let Some(done) = crate::draft_cpp::library::filled(code, &numbers) {
            *code = done;
        }
    }
    crate::draft_cpp::library::shaped(&mut needs);
    // `std::in_place`: all that there is to it is its type.
    let marks: Vec<(String, String)> = needs.iter().filter_map(|(name, code)| {
        let ty = code.split_once("CppGlobal<crate::cpp::library::").filter(|_| code.contains("pub static ") && code.contains("CppGlobal::new(|| unimplemented!("))?.1.split_once('>')?.0;
        needs.get(ty)?.contains(&format!("pub struct {ty};")).then(|| (name.clone(), format!("{}CppGlobal::new(|| Default::default());", code.split_once("CppGlobal::new(").unwrap().0)))
    }).collect();
    needs.extend(marks);
    // What an older draft asked for and nothing uses now.
    let words = |t: &str| t.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let used: BTreeSet<String> = texts.values().flat_map(|t| words(t)).collect();
    let mut among: BTreeMap<String, usize> = BTreeMap::new();
    for w in needs.values().flat_map(|c| words(c).into_iter().collect::<BTreeSet<_>>()) {
        *among.entry(w).or_default() += 1;
    }
    needs.retain(|name, code| !code.lines().any(|l| l.starts_with("pub fn ")) || code.contains("\nimpl") || used.contains(name) || among.get(name).is_none_or(|n| *n > 1));
    let list: String = needs.values().map(|said| format!("{said}\n\n")).collect();
    let list = format!(
        "// What the project uses of libraries that are not part of it: {} names.\n// What says `unimplemented!` has to be written by hand or replaced.\n{HEAD}\nuse super::cpp_own::*;\n{GLOBAL}\n{list}", needs.len());
    write_text(&out.join("library.rs"), &list)?;
    write_text(&out.join("cpp_own.rs"), &format!("{HEAD}\n\n{OWN}"))?;
    for (module, text) in &mut texts {
        if let Some(new) = undefined(text, &methods) {
            write_text(&out.join(format!("{module}.rs")), &new)?;
            *text = new;
        }
    }
    let library = "library".to_owned();
    texts.insert(&library, list);
    let names = elsewhere(&texts, &declared);
    write_text(&out.join("names.rs"), &format!("// Where a name stands that one file declares and another defines.\n{HEAD}\n\n{names}"))?;
    modules.extend(["names".into(), "library".into(), "cpp_own".into()]);
    Ok(())
}

/// Name -> modules with something of that name. Namespace -> modules that have it.
type Index<'t> = (BTreeMap<(String, &'t str), BTreeSet<&'t str>>, BTreeMap<&'t str, BTreeSet<&'t str>>);

fn index<'t>(texts: &'t BTreeMap<&String, String>) -> Index<'t> {
    let (mut items, mut spaces): Index<'t> = Default::default();
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '#';
    for (module, text) in texts {
        spaces.entry("").or_default().insert(module);
        let mut inside: Vec<&str> = Vec::new();
        for line in text.lines() {
            // Four places for every module: a line further in belongs to a type or a function.
            let depth = line.len() - line.trim_start().len();
            if line.trim_end() == "}" || (line.trim() == "}" && depth < inside.len() * 4) {
                inside.truncate(depth / 4);
            } else if depth == inside.len() * 4 && let Some(name) = line.trim_start().strip_prefix("pub mod ").and_then(|l| l.strip_suffix(" {")) {
                inside.push(name.trim_start_matches("r#"));
                continue;
            }
            if let Some(list) = line.strip_prefix(NAMESPACES) {
                for path in list.split_whitespace() {
                    spaces.entry(path).or_default().insert(module);
                }
            }
            let Some(rest) = line.trim_start().strip_prefix("pub ").filter(|_| depth == inside.len() * 4) else { continue };
            let Some(rest) = ["fn ", "struct ", "union ", "type ", "const ", "static mut ", "static "].iter().find_map(|k| rest.strip_prefix(k)) else { continue };
            items.entry((inside.join("::"), &rest[..rest.find(|c| !word(c)).unwrap_or(rest.len())])).or_default().insert(module);
        }
    }
    (items, spaces)
}

/// The last name of a class and its methods.
fn methods(text: &str) -> Vec<(String, String)> {
    let (mut out, mut class) = (Vec::new(), String::new());
    for line in text.lines() {
        let line = line.trim_start();
        if let Some(of) = line.strip_prefix("impl ").and_then(|l| l.strip_suffix(" {")).filter(|l| !l.contains(" for ")) {
            class = of.rsplit("::").next().unwrap_or(of).to_owned();
        } else if let Some(rest) = line.strip_prefix("pub ").map(|l| l.trim_start_matches("unsafe ")).and_then(|l| l.strip_prefix("fn ")) {
            out.push((class.clone(), rest.split(['(', '<']).next().unwrap_or_default().to_owned()));
        }
    }
    out
}

/// A table of virtual methods names all of them, also one that no file of the project gives a body. That one stops when it is called.
fn undefined(text: &str, known: &BTreeSet<(String, String)>) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let (mut from, mut changed) = (0, false);
    while let Some(i) = text[from..].find("{ unsafe fn call(at: *mut ").map(|i| i + from) {
        let Some(end) = text[i..].find(" } } call }").map(|e| e + i) else { break };
        let open = "{ unsafe { ";
        let Some(body) = text[i..end].rfind(open).map(|b| b + i + open.len()) else { break };
        let does = &text[body..end];
        // `(*(at as *mut Class)).method(__a0)`
        let gone = does.starts_with("(*(").then(|| does.split_once(")).")).flatten().and_then(|(object, call)| {
            let class = object.rsplit_once(" as *mut ")?.1;
            let method = call.split('(').next()?;
            let class = class.rsplit("::").next()?;
            (class.chars().all(|c| c.is_alphanumeric() || c == '_') && !known.contains(&(class.to_owned(), method.to_owned()))).then(|| format!("{class}::{method}"))
        });
        out.push_str(&text[from..body]);
        match gone {
            Some(name) => { out.push_str(&format!("unimplemented!(\"{name}: no file defines it\")")); changed = true; }
            None => out.push_str(does),
        }
        from = end;
    }
    out.push_str(&text[from..]);
    changed.then_some(out)
}

#[test]
fn tables_stop_where_no_file_has_the_method() {
    let text = "impl A {\n    pub fn Run(&mut self) {}\n}\nRun: { unsafe fn call(at: *mut A) { unsafe { (*(at as *mut A)).Run() } } call }, Get: { unsafe fn call(at: *mut A, __a0: bool) -> u32 { unsafe { (*(at as *mut A)).Get(__a0) } } call }, }";
    let known = methods(text).into_iter().collect();
    let new = undefined(text, &known).unwrap();
    assert!(new.contains("(*(at as *mut A)).Run() } } call }") && new.contains("-> u32 { unsafe { unimplemented!(\"A::Get: no file defines it\") } } call }"), "{new}");
    assert!(undefined(&new, &known).is_none());
}

/// A name with nothing in the place of each number that stands for itself.
fn without_numbers(name: &str) -> String {
    name.split('_').filter(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())).collect::<Vec<_>>().join("_")
}

/// `pub use` for every `crate::cpp::names::A::B::item` in the drafts whose item one of them has.
/// `declared`: what no file defines, and its name in `library.rs`.
/// A name that nobody knows is left out, so the compiler tells about it.
fn elsewhere(texts: &BTreeMap<&String, String>, declared: &BTreeMap<String, String>) -> String {
    let (items, spaces) = index(texts);
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '#';
    const HERE: &str = "crate::cpp::names::";
    let wanted: BTreeSet<&str> = texts.values().flat_map(|t| t.match_indices(HERE).map(move |(i, _)| {
        let rest = &t[i + HERE.len()..];
        &rest[..rest.find(|c: char| !word(c) && c != ':').unwrap_or(rest.len())]
    })).collect();
    let mut names = Space::default();
    let mut seen = BTreeSet::new();
    for path in wanted {
        let parts: Vec<&str> = path.split("::").filter(|p| !p.is_empty()).collect();
        if let Some((flat, n)) = (1..=parts.len()).find_map(|n| declared.get(&parts[..n].join("::")).map(|f| (f, n))) {
            let space: Vec<&str> = parts[..n - 1].iter().map(|p| p.trim_start_matches("r#")).collect();
            if seen.insert((space.join("::"), parts[n - 1])) {
                names.at(&space).lines.push(format!("pub use crate::cpp::library::{flat} as {};", parts[n - 1]));
            }
            continue;
        }
        for (i, item) in parts.iter().enumerate() {
            let space = parts[..i].iter().map(|p| p.trim_start_matches("r#")).collect::<Vec<_>>().join("::");
            let (Some(there), Some(having)) = (spaces.get(space.as_str()), items.get(&(space.clone(), *item))) else {
                // `Open<std::ios::in>` is a version for 1 with one C++ library and for 8 with another.
                if i + 1 == parts.len() && item.contains("_of_") {
                    // A parameter can go by another name there: then what the version is for has to be the same.
                    let whole = |n: &str| Some(without_numbers(n));
                    let ends = |n: &str| Some(format!("{} of {}", n.split('_').next()?, without_numbers(n.rsplit_once("_of_")?.1)));
                    let only = |of: &dyn Fn(&str) -> Option<String>| {
                        let mut near = items.range((space.clone(), "")..).take_while(|(k, _)| k.0 == space).filter(|(k, _)| of(k.1).is_some_and(|n| of(item) == Some(n)));
                        near.next().filter(|_| near.next().is_none())
                    };
                    if let Some(((_, is), from)) = only(&whole).or_else(|| only(&ends)) && let Some(module) = from.iter().next() && seen.insert((space.clone(), *item)) {
                        names.at(&parts[..i].iter().map(|p| p.trim_start_matches("r#")).collect::<Vec<_>>()).lines
                            .push(format!("pub use crate::cpp::{module}::{}::{is} as {item};", parts[..i].join("::")).replace("::::", "::"));
                    }
                }
                continue
            };
            // A file that defines it comes before a header.
            let Some(module) = there.intersection(having).min_by_key(|m| (m.ends_with("_h") || m.ends_with("_t"), **m)) else { continue };
            if seen.insert((space, *item)) {
                names.at(&parts[..i].iter().map(|p| p.trim_start_matches("r#")).collect::<Vec<_>>()).lines
                    .push(format!("pub use crate::cpp::{module}::{};", parts[..=i].join("::")));
            }
            break;
        }
    }
    let mut lines = Vec::new();
    names.write(0, &mut lines);
    lines.join("\n") + "\n"
}

#[test]
fn gathers_versions_and_names_of_all_files() {
    let tmp = tempfile::tempdir().unwrap();
    let (out, versions) = (tmp.path().join("out"), tmp.path().join("versions"));
    fs::create_dir_all(&out).unwrap();
    fs::create_dir_all(&versions).unwrap();
    let version = |name: &str| Version { module: "box_h_t".into(), inside: vec!["A".into()], name: name.into(), code: format!("pub struct {name};"), deferred: vec![] };
    fs::write(versions.join("a.json"), serde_json::to_string(&Made { versions: vec![version("Box_i32")], needs: Needs::new() }).unwrap()).unwrap();
    fs::write(versions.join("b.json"), serde_json::to_string(&Made { versions: vec![version("Box_i32"), version("Box_u8")], needs: [("size_i32".to_owned(), "pub fn size_i32() {}".to_owned()), ("old_i32".to_owned(), "pub fn old_i32() {}".to_owned())].into() }).unwrap()).unwrap();
    fs::write(out.join("a.rs"), format!("// Auto\n{NAMESPACES}A A::B\npub mod A {{\n    pub mod B {{\n        pub fn f() {{ crate::cpp::names::A::B::f(); crate::cpp::names::A::Box_u8; crate::cpp::names::A::gone(); crate::cpp::library::size_i32() }}\n}} }}\n")).unwrap();
    let mut modules = BTreeSet::from(["a".to_owned()]);
    gather(&out, &versions, &mut modules).unwrap();
    assert_eq!(modules.iter().map(String::as_str).collect::<Vec<_>>(), ["a", "box_h_t", "cpp_own", "library", "names"]);
    let made = fs::read_to_string(out.join("box_h_t.rs")).unwrap();
    assert_eq!((made.matches("struct Box_i32").count(), made.matches("struct Box_u8").count(), made.matches("pub mod A").count()), (1, 1, 1), "{made}");
    let names = fs::read_to_string(out.join("names.rs")).unwrap();
    assert!(names.contains("pub use crate::cpp::a::A::B::f;") && names.contains("pub use crate::cpp::box_h_t::A::Box_u8;") && !names.contains("gone"), "{names}");
    let library = fs::read_to_string(out.join("library.rs")).unwrap();
    assert!(library.contains("pub fn size_i32() {}") && !library.contains("old_i32"), "{library}");
}

/// `Base<T, true>` in one file is `Base<T, false>` in another, and the class above them has one of the two.
#[test]
fn versions_that_only_one_library_tells_apart_are_one() {
    let version = |name: &str, code: String| Version { module: "box_h_t".into(), inside: vec![], name: name.into(), code, deferred: vec![] };
    let unit = |n: usize| Made { versions: vec![
        version(&format!("Base_u8_{n}"), format!("pub struct Base_u8_{n} {{\n    pub a: u8,\n}}")),
        version("Box_u8", format!("#[repr(C)]\npub struct Box_u8 {{\n    pub base_Base_u8_{n}: Base_u8_{n},\n    pub b: u32,\n}}\n\nimpl std::ops::Deref for Box_u8 {{ type Target = Base_u8_{n}; }}")),
    ], needs: Needs::new() };
    assert_eq!(alike(&[unit(0), unit(1), unit(0)]), [("Base_u8_1".to_owned(), "Base_u8_0".to_owned())]);
    assert_eq!(renamed("Base_u8_1 as_Base_u8_1_mut Base_u8_12", &alike(&[unit(0), unit(1), unit(0)])), "Base_u8_0 as_Base_u8_0_mut Base_u8_12");
    let mut both = unit(1);
    both.versions.extend(unit(0).versions);
    assert!(alike(&[unit(0), both, unit(0)]).is_empty());
    let guid = |is: &str| Made { versions: vec![version("Guid", format!("pub struct Guid {{\n    pub base_{is}: crate::cpp::library::{is},\n}}\n\nimpl Guid {{\n    pub fn as_{is}(&self) {{}}\n}}"))], needs: Needs::new() };
    let mut all = [guid("mpl_bool_true"), guid("move_bool_true"), guid("mpl_bool_true")];
    one_name(&mut all);
    assert_eq!(all[0].versions[0].code, all[1].versions[0].code);
}

/// Three files that use each other's names in every way that a project does. Together they must be one crate.
#[test]
fn files_find_each_others_names() {
    use std::ffi::OsString;
    let clang = crate::common::clang_pp().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
    write("types.h", "#pragma once\ntypedef unsigned int u32;\nusing u8 = unsigned char; using u16 = unsigned short;\n");
    // Not a file of the project.
    write("lib.h", r#"#pragma once
struct LibPoint { unsigned x; const char* name; union { unsigned raw; float part; }; };
struct LibPacket { unsigned size; LibPoint at; LibPoint* next; unsigned cells[3]; void* host; };
template <class T> struct Lib_simple_types { using value_type = T; };
template <class S> struct LibIter { using value_type = typename S::value_type; using pointer = value_type*; using reference = value_type&; reference operator*() const; pointer operator->() const; LibIter& operator++(); bool operator!=(const LibIter& o) const; };
template <class T> struct LibList { using value_type = T; LibIter<Lib_simple_types<T>> begin(); LibIter<Lib_simple_types<T>> end(); };
template <class T, T v> struct LibConst { static constexpr T value = v; }; template <class A, class B> struct LibSame : LibConst<bool, false> {}; template <class A> struct LibSame<A, A> : LibConst<bool, true> {};
template <class A, class B> constexpr bool lib_same_v = false; template <class A> constexpr bool lib_same_v<A, A> = true;
typedef LibPacket* LibHandle; typedef unsigned lib_u32;
lib_u32 LibSend(LibHandle packet, lib_u32 flags); LibPacket* LibMake(lib_u32 size);
"#);
    write("timer.h", r#"#pragma once
#include "types.h"
#include "lib.h"
namespace Core { struct Sender { LibPacket own; LibHandle last; u32 Send(LibPacket* p, u32 flags); }; }
namespace Core {
enum class Mode : u8 { Idle, Run = 4 };
enum { Plain = 3 };
class Timer;
template <class T> struct Box { T value; T get() const; };
template <class T> T Box<T>::get() const { return value; }
template <class T> T twice(T x) { return x + x; }
class Timer {
public:
    struct Event { u32 when; Mode mode; };
    enum State { Off, On };
    static constexpr u32 Rate = 60;
    static u32 made;
    Timer(u32 start);
    void Add(u32 n);
    void Add(u32 n, u32 times);
    u32 Now() const;
    bool operator==(const Timer& other) const;
    Event last;
    State state;
private:
    u32 now;
};
u32 Later(const Timer& t);
u32 Later(const Timer& t, u32 by);
}
namespace Core { u32 Again(u32 x); template <class T, bool ranged = false> struct Setting { T now; T get() { return ranged ? now + 1 : now; } }; }
namespace Core { class Never; extern const u32 Outside; template <class T> struct Base { struct Info { T a; }; using Row = Info; }; template <class T> struct Shown { T a; }; }
struct Derived : Core::Base<u32> { u32 Sum(u32 n) { static const Row rows[2] = {{1}, {2}}; const Row& r = rows[1]; return r.a + n; } Core::Never* never = nullptr; };
namespace Core { enum class Sort { Idle, Chest }; struct Chest { u32 a; }; Box<Chest>* Find(Box<Chest>* b); Setting<short>* Pick(Setting<short>* s, Setting<short, true>* t); }
namespace std { struct Extra { u32 a; u32 Get() { return a; } }; }
template <class... Ts> struct Both : Ts... { using Ts::operator()...; }; template <class... Ts> Both(Ts...) -> Both<Ts...>;
enum class Kind { A, B, Count }; struct Kinds { u8 on[(int)Kind::Count]; u32 All() { u32 n = 0; for (auto k : on) n += k; return n; } };
namespace Core { class Device { public: virtual ~Device() = default; virtual u32 Read(u32 at) = 0; virtual u32 Size() const { return 4; } }; class Disk : public Device { public: u32 Read(u32 at) override; u32 Size() const override; }; template <class T> class Cached : public Device { T last{}; public: u32 Read(u32 at) override { last = T(at); return last; } }; u32 Reads(Device& d); }
struct Later { Later() { goto end; end:; } int Jump(int x) { goto end; end: return x; } }; int Jump(int x) { goto end; end: return x; } inline int Jumps(Later& l) { return l.Jump(1) + Jump(2); }
template <class C> struct Wrapped { template <auto F> u32 Wrap(u32 n) { return Helper<decltype(F)>::Call(*static_cast<C*>(this), F, n); }
  private: template <class T> struct Helper; template <class R, class... T> struct Helper<R (C::*)(T...)> { static u32 Call(C& c, R (C::*f)(T...), u32 n) { return (c.*f)(n) + sizeof...(T); } }; };
struct Calls : Wrapped<Calls> { u32 Twice(u32 n) { return n * 2; } u32 Go() { return Wrap<&Calls::Twice>(4); } };
template <u32 At, u32 Bits> struct Slice { static constexpr u32 Mask = ((~0u) >> (32 - Bits)) << At; static constexpr u32 Top = At + Bits; u32 raw; u32 Get() const { return (raw & Mask) >> At; } u32 End() const { return Top; } };
template <class T> struct Has { T a = 5; T b{7}; u32 c = sizeof(T); }; u32 Halved(Has<u8>* h);
u32 Listed(LibList<LibPoint>& all);
template <class T> u32 Kinded(T t) { if (!LibSame<T, u32>::value) return t.x; u32 r = LibConst<int, 6>::value; if (lib_same_v<T, u32>) r += 2; return r; }
struct Reader { u32 at; template <class T> Reader(T a, T b) : at(a + b) {} Reader() = default; template <class T> T Take() { at += sizeof(T); return T(at); } template <class T> void Give(T v); static u32 All; struct Inner { template <class T> u32 Size(T) { return sizeof(T); } }; };
template <class T> void Reader::Give(T v) { at += v; }
union Slices { u32 raw; Slice<4, 3> mid; };
extern "C" u32 SystemTicks(u32 kind); extern "C" u32 OwnTicks(u32 kind);
constexpr u32 Rows = 2;
struct Sheet { u32 cells[Rows][Core::Timer::Rate + 1ULL]; };
namespace Core {
const Setting<u8>* Show(const Setting<u8>* s);
template <class T> struct Kept { static T list; static u32 count; }; template <class T> T Kept<T>::list; template <class T> u32 Kept<T>::count = 4;
struct Keeper { u32 a; template <class A> void Keep(A& to, u32 n); };
#define MAKE_SAID(T) template <class A> void MakeIn(A& from, T* at, u32 n);
#define MAKE_BODY(T) template <class A> void MakeIn(A& from, T* at, u32 n) { at->Add(from.now + n); } \
    template void MakeIn<Setting<u8>>(Setting<u8>& from, T* at, u32 n);
MAKE_SAID(Timer)
struct Values { Setting<u32> a; Setting<u32, true> b; };
template <class T> T& Global();
template <> Timer& Global();
template <> Values& Global();
u32 Parts(const Values& v);
u32 Parts(u32 v, u32 w);
}
"#);
    write("timer.cpp", r#"#include "timer.h"
namespace Core {
static u32 Parts(u8 v) { return v + 1u; }
u32 Parts(const Values& v) { Values w = v; return w.a.get() + w.b.get() + Parts(u8(3)); }
u32 Parts(u32 v, u32 w) { return v + Global<Values>().a.now + Global<Timer>().Now(); }
static Values values; static Timer timer(3);
template <> Timer& Global() { return timer; }
template <> Values& Global() { return values; }
u32 Timer::made = 0;
u32 Halved(Has<u8>* h) { Has<u8> own; *h = own; return own.a + own.c; }
u32 Listed(LibList<LibPoint>& all) { u32 r = 0; for (auto& p : all) { p.x += 1; r += p.x; } auto it = all.begin(); return it->x + (*it).x + r; }
u32 Kinds() { LibPoint p{3, "k"}; return Kinded(p); }
template <class A> void Keeper::Keep(A& to, u32 n) { to.now += a + n + Kept<u16>::count; Kept<u16>::list = 3; }
template void Keeper::Keep<Setting<u8>>(Setting<u8>& to, u32 n);
MAKE_BODY(Timer)
u32 Core::Disk::Read(u32 at) { if (at > 100) throw at; return at * 2; }
u32 Core::Reads(Device& d) { Cached<u8> c; try { return d.Read(5) + d.Size() + c.Read(300); } catch (u32 at) { return at; } }
u32 Reads() { Reader r(u8(1), u8(2)); r.Give(u8(3)); Reader::Inner i; return r.Take<u8>() + i.Size(u8(1)); }
u32 Slid(Slices s) { return s.mid.Get(); }
u32 Sender::Send(LibPacket* p, u32 flags) {
    LibPoint point{flags, "a"}; point.x += p->size; own.at = point; own.at.x = 2; own.cells[1] = flags; p->next = &own.at; p->next->raw = 7; last = p;
    LibPacket* made = LibMake(own.size); made->host = nullptr; return LibSend(p, flags) + LibSend(last, own.cells[1]) + p->next->x;
}
const Setting<u8>* Show(const Setting<u8>* s) { return s; }
auto Tail(const Timer& t) -> decltype(t.Now()) { return t.Now(); }
u32 Ticks(u32 x) { Sheet s; s.cells[1][60] = x; if (x == 9) __builtin_trap(); Calls calls; if (calls.Go() == 1) return 1; Derived d; Core::Shown<Core::Timer::State> shown{Core::Timer::On}; const Core::Shown<Core::Timer::State>* at = &shown; if (d.never) return at->a; return d.Sum(1) + Core::Outside + SystemTicks(x) + OwnTicks(s.cells[1][60]); }
Box<Chest>* Find(Box<Chest>* b) { return b; }
Setting<short>* Pick(Setting<short>* s, Setting<short, true>* t) { return t->get() ? s : nullptr; }
static u32 helper(u32 x) { std::Extra e{x}; return e.Get() + Timer::Rate; }
Timer::Timer(u32 start) : now(start) { state = On; }
void Timer::Add(u32 n) { now += helper(n); }
void Timer::Add(u32 n, u32 times) { now += n * times; }
u32 Timer::Now() const { return now; }
bool Timer::operator==(const Timer& other) const { return now == other.now; }
u32 Later(const Timer& t) { return t.Now() + Plain; }
}
extern "C" u32 OwnTicks(u32 kind) { return kind; }
namespace Core { u32 Later(const Timer& t, u32 by) { return t.Now() + by; } }
"#);
    write("main.cpp", r#"#include "timer.h"
static u32 helper(u32 x) { return x; }
u32 Core::Again(u32 x) { return twice(x); }
u32 start() {
    Both both{[](u32 v) { return v + 1; }, [](u8 v) { return v + 2u; }, [](u32 v, u32 w) { return v + w; }};
    Core::Disk disk; Core::Cached<u16> cached; if (Core::Reads(disk) + Core::Reads(cached) == 3) if (auto* real = dynamic_cast<Core::Disk*>(static_cast<Core::Device*>(&disk))) return real->Size();
    Core::Setting<u8> set{1}; Core::Keeper keeper{2}; keeper.Keep(set, 1); Core::Kept<u8>::list += set.now; if (Core::Kept<u8>::list == 9) return Core::Kept<u8>::count;
    Core::Timer other(1); Core::MakeIn(set, &other, 2);
    Reader reader(1u, 2u); reader.Give(5u); if (reader.Take<u16>() == 7) return Reader::Inner().Size(3u); Reader again; again.Give(u8(2));
    Core::Timer t(2); Slices slices; slices.raw = 9; Has<u8>* has = nullptr; if (has) return sizeof(*has); if (slices.mid.End() == 3) return 0;
    t.Add(1);
    t.Add(1, 2);
    Core::Box<u32> box;
    box.value = Core::Again(t.Now());
    Core::Timer::Event e;
    e.when = helper(box.get());
    Core::Setting<u8> s{4};
    return s.get() + e.when + Core::Later(t) + Core::Later(t, 5) + Core::Timer::Rate;
}
"#);
    let files: Vec<String> = ["main.cpp", "timer.cpp", "timer.h", "types.h"].map(str::to_owned).into();
    let home = super::home(&root, &files);
    let port = root.join("port");
    let (out, versions) = (port.join("src/cpp"), root.join("versions"));
    fs::create_dir_all(&out).unwrap();
    fs::create_dir_all(&versions).unwrap();
    let mut flags: Vec<OsString> = crate::listing::cpp_target_flags(&clang);
    flags.push("-std=c++20".into());
    let mut modules = BTreeSet::new();
    let mut code = String::new();
    for (unit, wanted) in [("main.cpp", vec!["main.cpp", "types.h"]), ("timer.cpp", vec!["timer.cpp", "timer.h"])] {
        let raw = crate::listing::dump_cpp_ast(&clang, &flags, &root.join(unit), &root).unwrap();
        let arena = bumpalo::Bump::new();
        let tree = crate::ast::read(arena.alloc_slice_copy(&raw), &arena).unwrap();
        let known = crate::draft_cpp::index(tree, Some(&home));
        let made = crate::draft_cpp::draft_versions(tree, &home, &mut known.fork());
        for file in wanted {
            let path = root.join(file);
            let found = crate::ast::walk(tree).map(|n| n.loc.file).find(|f| home(f).is_some() && home(f) == home(&path.to_string_lossy())).unwrap();
            let report = crate::draft_cpp::draft_indexed(tree, &super::spelled(Path::new(found)), known.fork());
            assert!(report.deferred.iter().all(|d| d.1.contains("GotoStmt")), "{file}: {:?}", report.deferred);
            let module = home(found).unwrap();
            code.push_str(&format!("==== {module}\n{}\n", report.rust_code));
            fs::write(out.join(format!("{module}.rs")), report.rust_code).unwrap();
            modules.insert(module);
        }
        fs::write(versions.join(format!("{unit}.json")), serde_json::to_string(&Made { versions: made, needs: known.needs() }).unwrap()).unwrap();
    }
    gather(&out, &versions, &mut modules).unwrap();
    code.push_str(&fs::read_to_string(out.join("timer_h_t.rs")).unwrap());
    let list: String = modules.iter().map(|m| format!("pub mod {m};\n")).collect();
    fs::write(out.join("mod.rs"), list).unwrap();
    let version = fs::read_to_string(out.join("timer_h_t.rs")).unwrap();
    assert!(version.matches("pub fn get(").count() == 5, "{version}"); // each from a file that uses it
    assert!(version.contains("Slice_4_3_Mask: u32 = ") && version.contains("Slice_4_3_Top: u32 = ") && !version.contains("Mask: u32 = 0;"), "{version}");
    assert!(!version.contains("no file makes") && version.matches("impl Default for Has_unsigned_char").count() == 1, "{version}");
    assert!(version.contains("fn MakeIn_") && version.contains("fn Keep_") && !fs::read_to_string(out.join("library.rs")).unwrap().contains("MakeIn"), "{version}");
    fs::write(port.join("src/lib.rs"), "pub mod cpp;\n").unwrap();
    let found = super::compile::compile(&port, None).unwrap();
    assert_eq!(found["errors"], 0, "{}\n{code}", super::compile::told(&found, 20));
}

/// Drafts a project of one file, then runs the original and the port and compares what they give for many numbers.
#[cfg(test)]
fn runs_alike(code: &str, names: &[&str]) {
    let clang = crate::common::clang_pp().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let calls: String = names.iter().map(|n| format!("printf(\"{n} %u %u\\n\", n, {n}(n)); ")).collect();
    fs::write(root.join("unit.cpp"), code).unwrap();
    // The part of Boost that is not only headers.
    let parts = ["archive_exception", "basic_archive", "basic_iarchive", "basic_iserializer", "basic_oarchive", "basic_oserializer", "basic_pointer_iserializer", "basic_pointer_oserializer", "basic_serializer_map", "binary_oarchive", "extended_type_info", "extended_type_info_typeid", "void_cast", "stl_port", "utf8_codecvt_facet"];
    let parts: String = parts.iter().filter(|_| code.contains("<boost/archive/")).map(|p| format!("#include <libs/serialization/src/{p}.cpp>\n")).collect();
    fs::write(root.join("start.cpp"), format!("#include \"unit.cpp\"\n{parts}#include <cstdio>\nextern \"C\" void original() {{ for (unsigned n = 0; n < 40; ++n) {{ {calls} }} std::fflush(stdout); }}\n")).unwrap();
    let mut flags: Vec<std::ffi::OsString> = crate::listing::cpp_target_flags(&clang);
    flags.push("-std=c++20".into());
    flags.push("-DBOOST_ALL_NO_LIB".into());
    flags.extend(crate::common::c_headers().into_iter().flat_map(|h| crate::cmd!["-isystem", h]));
    let kits = crate::common::c_headers().into_iter().filter(|h| code.contains("<windows.h>") && h.to_string_lossy().ends_with("ucrt")).flat_map(|h| ["um", "shared"].map(|k| std::path::Path::new(&h).with_file_name(k)));
    flags.extend(kits.flat_map(|h| crate::cmd!["-isystem", h]));
    flags.extend(std::env::var_os("BOOST").filter(|_| code.contains("<boost/")).into_iter().flat_map(|h| crate::cmd!["-isystem", h]));
    // Crypto++, with the library `cryptopp.lib` next to its headers.
    let cipher = std::env::var_os("CRYPTOPP").filter(|_| code.contains("<cryptopp/")).map(std::path::PathBuf::from);
    flags.extend(cipher.iter().flat_map(|h| crate::cmd!["-DCRYPTOPP_DISABLE_ASM=1", "-isystem", h.join("include")]));
    let exe = root.join("original.exe");
    let more = code.contains("<boost/archive/");
    let original = std::thread::spawn({
        let (clang, flags, root, exe) = (clang.clone(), flags.clone(), root.clone(), exe.clone());
        move || {
            let object = root.join("original.obj");
            let made = std::process::Command::new(&clang).args(&flags).args(["-fms-runtime-lib=dll", "-c"]).arg(root.join("start.cpp")).arg("-o").arg(&object).output().unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
            // These two do not go into one file.
            let second = root.join("second.obj");
            if more {
                fs::write(root.join("second.cpp"), "#include <libs/serialization/src/binary_iarchive.cpp>\n").unwrap();
                let made = std::process::Command::new(&clang).args(&flags).args(["-fms-runtime-lib=dll", "-c"]).arg(root.join("second.cpp")).arg("-o").arg(&second).output().unwrap();
                assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
            }
            fs::write(root.join("original.rs"), "unsafe extern \"C\" { fn original(); }\nfn main() { unsafe { original() } }\n").unwrap();
            let made = std::process::Command::new("rustc").args(["--edition=2024", "-C"]).arg(format!("link-arg={}", object.display())).args(if more { vec!["-C".to_owned(), format!("link-arg={}", second.display())] } else { vec![] }).arg("-o").arg(&exe).arg(root.join("original.rs")).args(cipher.iter().flat_map(|h| crate::cmd!["-C", format!("link-arg={}", h.join("cryptopp.lib").display()), "-l", "advapi32"])).output().unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
            String::from_utf8(std::process::Command::new(&exe).output().unwrap().stdout).unwrap()
        }
    });
    let home = super::home(&root, &["unit.cpp".to_owned()]);
    let port = root.join("port");
    let (out, versions) = (port.join("src/cpp"), root.join("versions"));
    fs::create_dir_all(&out).unwrap();
    fs::create_dir_all(&versions).unwrap();
    let path = root.join("unit.cpp");
    let raw = crate::listing::dump_cpp_ast(&clang, &flags, &path, &root).unwrap();
    let arena = bumpalo::Bump::new();
    let tree = crate::ast::read(arena.alloc_slice_copy(&raw), &arena).unwrap();
    let known = crate::draft_cpp::index(tree, Some(&home));
    let made = crate::draft_cpp::draft_versions(tree, &home, &mut known.fork());
    let found = crate::ast::walk(tree).map(|n| n.loc.file).find(|f| home(f).is_some()).unwrap();
    let report = crate::draft_cpp::draft_indexed(tree, &super::spelled(Path::new(found)), known.fork());
    let module = home(found).unwrap();
    let draft = report.rust_code.clone();
    assert!(report.deferred.is_empty(), "{:?}\n{draft}", report.deferred);
    fs::write(out.join(format!("{module}.rs")), report.rust_code).unwrap();
    fs::write(versions.join("unit.json"), serde_json::to_string(&Made { versions: made, needs: known.needs() }).unwrap()).unwrap();
    let mut modules = BTreeSet::from([module.clone()]);
    gather(&out, &versions, &mut modules).unwrap();
    let library = fs::read_to_string(out.join("library.rs")).unwrap();
    let open: String = library.lines().filter(|l| l.contains("unimplemented!")).map(|l| format!("{l}\n")).collect();
    super::write_modules(&out, &modules).unwrap();
    let calls: String = names.iter().map(|n| format!("println!(\"{n} {{n}} {{}}\", cpp::{module}::{n}(n)); ")).collect();
    fs::write(port.join("src/main.rs"), format!("#![allow(warnings)]\nmod cpp;\nfn main() {{ cpp::cpp_start(); for n in 0..40u32 {{ {calls} }} }}\n")).unwrap();
    // To look at a port that does something else: `KEEP=<folder>`.
    if let Some(to) = std::env::var_os("KEEP").map(std::path::PathBuf::from) {
        fs::create_dir_all(to.join("cpp")).unwrap();
        fs::copy(port.join("src/main.rs"), to.join("main.rs")).unwrap();
        fs::read_dir(&out).unwrap().flatten().for_each(|f| drop(fs::copy(f.path(), to.join("cpp").join(f.file_name()))));
    }
    let exe = root.join("port.exe");
    let made = std::process::Command::new("rustc").args(["--edition=2024", "-o"]).arg(&exe).arg(port.join("src/main.rs")).output().unwrap();
    let said = String::from_utf8_lossy(&made.stderr);
    let wrong: Vec<&str> = said.split("\n\n").filter(|p| p.contains("error")).take(12).collect();
    assert!(made.status.success(), "{}\n{open}\n{draft}", wrong.join("\n\n"));
    let ran = std::process::Command::new(&exe).output().unwrap();
    assert!(ran.status.success(), "ran: {}\n{open}\n{draft}", String::from_utf8_lossy(&ran.stderr));
    let (ours, theirs) = (String::from_utf8_lossy(&ran.stdout).replace('\r', ""), original.join().unwrap().replace('\r', ""));
    let differ: Vec<String> = ours.lines().zip(theirs.lines()).filter(|(a, b)| a != b).map(|(a, b)| format!("port {a}, original {b}")).take(10).collect();
    assert!(differ.is_empty() && ours.lines().count() == 40 * names.len() && ours.lines().count() == theirs.lines().count(), "{differ:?}\n{draft}");
}

#[test]
fn wide_texts_and_bits_run_like_the_original() {
    runs_alike(r#"
#include <algorithm>
#include <bitset>
#include <cstring>
#include <string>
#include <string_view>
#include <vector>
typedef unsigned short u16; typedef unsigned u32; typedef unsigned long long u64;
u32 raw(const char* p) { u32 r = 0; while (*p) r = r * 31 + u32(*p++); return r; }
u32 raw16(const char16_t* p) { u32 r = 0; while (*p) r = r * 31 + u32(*p++); return r; }
u32 zero(u32 n) { std::string s; for (u32 i = 0; i < n; i++) s.push_back(char('a' + i % 20)); std::string t = s; const std::string u = s + "/"; std::string_view v = u; u32 r = raw(s.c_str()) + raw(t.data()) * 3 + raw(u.c_str()) * 5; s += "xy"; r += raw(s.c_str()) + u32(std::strlen(t.c_str())); for (char c : v) r = r * 3 + u32(c); return r; }
std::u16string Wide(u32 n) { std::u16string w = u"Mario \u00e9"; for (u32 i = 0; i < n % 5; i++) w.push_back(char16_t(0x3041 + i)); return w; }
u32 wide(u32 n) {
    std::u16string w = Wide(n); u32 r = raw16(w.c_str()) + u32(w.size()) * 7; std::vector<u16> all(w.begin(), w.end()); r = r * 3 + all.back(); std::u16string again(all.begin(), all.end()); r = r * 2 + (again == w); const std::u16string_view seen = w; r += u32(seen.size()) + seen[1];
    std::u16string four(n % 4 + 1, u'x'); four += u"yz"; four.resize(9, u'-'); r = r * 31 + raw16(four.data()); r += u32(four.find(u'y', 0)) * 100; const auto cut = w.find(u' '); if (cut != std::u16string::npos) w.erase(cut, 2); r = r * 31 + raw16(w.c_str());
    char16_t room[4] = {}; w.copy(room, 3, 1); r = r * 31 + raw16(room); std::u16string part(room, 2); std::u16string whole{room}; return r * 31 + raw16(part.c_str()) + u32(whole.length()) + (part == u"ar");
}
u32 bits(u32 n) {
    std::bitset<32> a(n * 77777u); std::bitset<128> b; b.set(); b.reset(n); b.set(100, n % 2); std::bitset<8> c; c[n % 8] = true; c.flip(3); u32 r = u32(a.count()) + u32(b.count()) * 100 + u32(c.to_ulong()) * 7;
    const std::bitset<32> k = (a & std::bitset<32>(0xff00)) | std::bitset<32>(n); r = r * 31 + u32(k.to_ullong()) + k[3] + a.test(5) * 2 + c.all() + k.none() * 9 + u32((k << 3).to_ulong()) + u32((~c).to_ulong()); a.reset(); if (c[2]) r ^= 0x55; return r * 2 + a.none() + u32(b.size());
}
"#, &["zero", "wide", "bits"]);
}

#[test]
fn the_c_library_runs_like_the_original() {
    runs_alike(r#"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <functional>
#include <iterator>
#include <memory>
#include <numeric>
#include <semaphore>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned u32; typedef unsigned long long u64; typedef long long s64;
u32 raw(const char* p) { u32 r = 0; while (*p) r = r * 31 + u32(u8(*p++)); return r; }
u32 numbers(u32 n) {
    std::string t = std::to_string(n * 7919); std::string h = "0x" + t + "zz"; std::size_t used = 0; u32 r = u32(std::stoi(t)) + u32(std::stoul(h, &used, 16)); r = r * 3 + u32(used) + u32(std::stoull(t.substr(0, 2), nullptr, 16)); r += u32(std::stoi("  -12", 0, 16)) + u32(std::stof("2.5e1x") * 4);
    char* end = nullptr; r = r * 5 + u32(std::strtol("077 9", &end, 0)) + u32(*end) + u32(std::strtoull(t.c_str(), nullptr, 12)); r += u32(std::atoi("41a"));
    try { r += u32(std::stoi(n % 2 ? "x" : "99999999999")); } catch (const std::exception&) { r ^= 0x1234; }
    return r;
}
u32 scans(u32 n) {
    u8 m[6] = {}; int len = 0; char text[64]; std::strcpy(text, "0a:1b:2c:3d:4e:5f rest"); text[1] = char('a' + n % 6); int got = std::sscanf(text, "%hhx:%hhx:%hhx:%hhx:%hhx:%hhx%n", m, m + 1, m + 2, m + 3, m + 4, m + 5, &len);
    u32 r = u32(got) * 100 + u32(len); for (u8 b : m) r = r * 7 + b; u64 id = 0; u32 a = 0; char name[20] = {}; r = r * 3 + u32(std::sscanf("0004000000030800 17,Kart x", "%llx %u,%19s", &id, &a, name)); return r * 5 + u32(id >> 3) + a + raw(name) + u32(std::sscanf("zz", "%d", &len));
}
u32 letters(u32 n) {
    char a[12]; std::memset(a, 'q', 12); std::strncpy(a, "Mario", n % 9); a[11] = 0; u32 r = raw(a) + u32(a[7]); char b[20] = "ab"; std::strcat(b, a); r = r * 3 + raw(b) + u32(std::strlen(b)); const char* at = std::strchr(b, 'r'); const char* part = std::strstr(b, "ar"); r += at ? u32(at - b) : 77; r += part ? u32(part - b) * 5 : 99; const char* last = std::strrchr(b, 'q'); return r + (last ? u32(last - b) : 3);
}
u32 dates(u32 n) {
    std::time_t t = 86400ll * 200 * n + 12345; std::tm* d = std::localtime(&t); std::tm k = *d; u32 r = u32(k.tm_year) * 400 + u32(k.tm_yday) * 3 + u32(k.tm_hour) * 7 + u32(k.tm_min); r = r * 3 + u32(std::mktime(&k) == t); char text[40]; std::size_t len = std::strftime(text, sizeof(text), "%Y-%m-%d %H:%M:%S", d); r = r * 31 + raw(text) + u32(len);
    std::tm e = {}; e.tm_sec = 5; e.tm_min = 3; e.tm_hour = 2; e.tm_mday = 1; e.tm_mon = int(n % 12); e.tm_year = 100; e.tm_isdst = 0; s64 when = std::mktime(&e) * 1000; return r * 7 + u32(when / 1000) + u32(e.tm_wday) + u32(std::time(nullptr) > 1000);
}
enum class State { Idle, Busy, Done };
struct Room { std::atomic<State> state{State::Idle}; std::atomic<u32*> place{nullptr}; std::atomic<bool> on{false}; std::atomic<u32> count{3}; std::binary_semaphore gate{1}; std::vector<std::reference_wrapper<u32>> all; };
u32 shared(u32 n) {
    Room m; u32 v = n, w = 5; if (n % 3) m.state = State::Busy; m.place.store(&v); u32 r = m.state == State::Busy; *m.place.load() += 2; r = r * 10 + v; State old = State::Idle; r = r * 2 + m.state.compare_exchange_strong(old, State::Done); r = r * 3 + u32(old) + u32(m.state.load()); u32 three = n % 5; r = r * 2 + m.count.compare_exchange_strong(three, 9) + three + m.count;
    if (m.gate.try_acquire()) r += 1000; r = r * 2 + m.gate.try_acquire(); m.gate.release(); m.gate.acquire(); m.all.push_back(v); m.all.push_back(std::ref(w)); for (const auto& x : m.all) r = r * 3 + x.get(); m.all[1].get() = 8; return r * 2 + w;
}
u32 rows(u32 n) {
    std::vector<u32> v; for (u32 i = 0; i < 12; i++) v.push_back(i * n % 7); std::vector<u32> out; std::copy(v.begin(), v.end(), std::back_inserter(out)); std::vector<u16> small(12); std::transform(v.begin(), v.end(), small.begin(), [](u32 x) { return u16(x * 3); }); std::transform(v.begin(), v.end(), out.begin(), v.begin(), [n](u32 a, u32 b) { return a * n + b; });
    out.erase(std::remove_if(out.begin(), out.end(), [](u32 x) { return x % 3 == 1; }), out.end()); u32 r = u32(out.size()); for (u32 x : out) r = r * 5 + x; small.erase(std::remove(small.begin(), small.end(), u16(6)), small.end()); std::sort(small.begin(), small.end()); small.erase(std::unique(small.begin(), small.end()), small.end()); for (u16 x : small) r = r * 5 + x; r = r * 2 + std::binary_search(small.begin(), small.end(), u16(9));
    u32 k = n; std::generate(out.begin(), out.end(), [&k] { return k++; }); for (u32 x : out) r = r * 3 + x; std::string s = "Kart"; std::transform(s.begin(), s.end(), s.begin(), [](u8 c) { return char(c + 1); }); std::string more = "x"; std::copy(s.begin(), s.end(), std::back_inserter(more)); s = more; u8 a[4] = {1, 2, 3, 4}, b[4] = {1, 2, 9, u8(n)}, c[4]; std::transform(a, a + 4, b, c, std::bit_xor<>()); for (u8 x : c) r = r * 3 + x; auto [i, j] = std::mismatch(a, a + 4, b); return r + u32(i - a) * 7 + u32(j - b) + raw(s.c_str());
}
"#, &["numbers", "scans", "letters", "dates", "shared", "rows"]);
}

#[test]
fn streams_and_futures_run_like_the_original() {
    runs_alike(r#"
#include <chrono>
#include <ctime>
#include <functional>
#include <future>
#include <iomanip>
#include <memory>
#include <random>
#include <sstream>
#include <string>
#include <vector>
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned u32; typedef unsigned long long u64;
u32 raw(const std::string& s) { u32 r = 0; for (char c : s) r = r * 31 + u32(u8(c)); return r; }
u32 says(u32 n) {
    std::stringstream s; s << "n=" << n << ' ' << std::hex << std::setw(4) << std::setfill('0') << n * 77 << std::dec << ";" << -int(n) << "," << 1.5f * float(n) << "," << 0.1 * n * n * n << "," << (n % 2 == 0) << std::boolalpha << (n % 3 == 0); const std::string name = "Kart"; s << std::setw(7) << name << std::left << std::setw(3) << n << std::fixed << std::setprecision(2) << n / 7.0 << std::uppercase << std::hex << u16(n * 1000) << std::endl;
    std::ostringstream o; o.write("abc\0d", 5); o << s.str().size(); std::tm t = {}; t.tm_year = 100 + int(n); t.tm_mday = 3; o << std::put_time(&t, "%Y/%m/%d"); return raw(s.str()) * 3 + raw(o.str());
}
u32 reads(u32 n) {
    std::istringstream in("a,bb,,c" + std::string(n % 3, ',')); std::vector<std::string> all{{}}; while (std::getline(in, all.back(), ',')) all.emplace_back(); u32 r = u32(all.size()); for (const auto& s : all) r = r * 7 + raw(s) + 1; r = r * 2 + in.eof();
    std::stringstream more("12 -5 0x1f word 2.5 zz"); u32 a = 0; int b = 0; std::string w, x; double d = 0; more >> a >> b >> x >> w >> d; r = r * 31 + a + u32(b) + raw(x) + raw(w) + u32(d * 2); int fails = 7; more >> fails; r = r * 3 + u32(fails) + (more ? 1 : 0) + more.fail() * 5 + !more * 11;
    std::string bytes(n % 9, 'q'); std::istringstream left(bytes); char room[4] = {1, 2, 3, 4}; left.read(room, 4); r = r * 3 + u32(left.gcount()) + left.good() * 9; for (char c : room) r = r * 3 + u32(c); std::string line; std::istringstream lines("one\ntwo\n"); while (std::getline(lines, line)) r = r * 5 + raw(line); return r;
}
struct Job { u32 v = 0; void Run() { v += 5; } }; void add(Job& j, u32 by) { j.v += by; }
u32 later(u32 n) {
    u32 seen = 0; Job j; std::future<u32> f = std::async(std::launch::async, [n] { return n * 3; }); std::future<void> g = std::async(std::launch::async, [&seen, n] { seen = n + 1; }); std::future<void> none; u32 r = none.valid() + f.valid() * 2; r = r * 100 + f.get(); r = r * 2 + f.valid(); g.wait(); r += seen; auto h = std::async(std::launch::async, &Job::Run, std::ref(j)); h.wait(); none = std::move(h); r = r * 3 + j.v + none.valid();
    std::promise<u32> p; auto from = p.get_future(); r = r * 2 + (from.wait_for(std::chrono::milliseconds(0)) == std::future_status::ready); p.set_value(n + 9); r = r * 2 + (from.wait_for(std::chrono::milliseconds(5)) == std::future_status::ready) + from.get(); auto task = std::make_shared<std::packaged_task<void()>>([&seen] { seen *= 2; }); auto done = task->get_future(); std::function<void()> run = [task]() { (*task)(); }; run(); done.get(); return r * 5 + seen;
}
u32 chance(u32 n) { std::mt19937 g(n * 99), usual; u32 r = 0; for (u32 i = 0; i < 700; i++) r = r * 3 + u32(g()); r += u32(usual()); std::uniform_int_distribution<> d(3, 3 + int(n % 2) * 0); std::mt19937 again(std::random_device{}()); return r * 2 + u32(d(again)); }
"#, &["says", "reads", "later", "chance"]);
}

#[test]
#[ignore = "needs BOOST, the folder of its headers"]
fn checksums_and_rings_run_like_the_original() {
    runs_alike(r#"
#include <boost/circular_buffer.hpp>
#include <boost/crc.hpp>
#include <string>
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned u32;
struct Frame { u32 at = 0, end = 0; };
u32 rings(u32 n) {
    boost::circular_buffer<Frame> f(4); boost::circular_buffer<u32> k(8); u32 r = 0; for (u32 i = 0; i < n % 7; i++) { f.push_back({i, i * n}); k.push_back(i + n); } if (!f.empty()) { f.back().at += 3; r = f.back().at * 10 + f.front().end; f.pop_back(); } r = r * 5 + u32(f.size()) + u32(k.size()) * 7 + f.full(); for (u32 i = 0; i < k.size(); i++) r = r * 3 + k[i]; return r;
}
u32 sums(u32 n) {
    std::string s = "The quick brown fox"; s.resize(n % 19); boost::crc_32_type c; c.process_bytes(s.data(), s.size()); c.process_byte(u8(n)); u32 r = c.checksum(); boost::crc_optimal<16, 0x1021, 0xffff, 0, false, false> d; d.process_bytes(s.data(), s.size()); r = r * 3 + d.checksum(); c.reset(); c.process_block(s.data(), s.data() + s.size()); return r * 3 + c.checksum();
}
"#, &["rings", "sums"]);
}

#[test]
fn places_without_a_name_run_like_the_original() {
    runs_alike(r#"
#include <cstdint>
#include <functional>
#include <memory>
#include <set>
#include <span>
#include <string>
#include <vector>
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned u32; typedef unsigned long long u64;
struct Swapped { u16 v = 0; Swapped& operator=(const u16& n) { v = u16(n << 8 | n >> 8); return *this; } bool operator==(const u16& n) const { return v == u16(n << 8 | n >> 8); } };
struct Mii { u8 all[5] = {}; Swapped sum; u16 Sum() const { u16 r = 7; for (u8 b : all) r = u16(r * 3 + b); return r; } void Fix() { sum = Sum(); } bool Good() const { return sum == Sum(); } };
struct Base { virtual ~Base() = default; u32 n = 0; virtual std::unique_ptr<Base> Copy() const { auto c = std::make_unique<Base>(); c->n = n + 1; return c; } };
struct Part { std::unique_ptr<Base> of; u32 at; Part(std::unique_ptr<Base>&& f, u32 a) : of(std::move(f)), at(a) {} };
struct Named { std::string name; std::string Name() const { return name + "x"; } };
struct Event { std::function<void(std::uintptr_t, int)> call; };
u32 sums(u32 n) { Mii m; m.all[n % 5] = u8(n); u32 r = m.Good(); m.Fix(); r = r * 2 + m.Good(); m.all[1] ^= 1; return r * 100000 + m.sum.v * 2 + m.Good(); }
u32 parts(u32 n) { Base b; b.n = n; auto p = std::make_unique<Part>(std::move(b.Copy()), n * 2); return p->of->n * 1000 + p->at; }
u32 either(u32 n) { u32 a = 1, b = 2; (n & 1 ? a = n : b = n * 3) += 5; const Named* k = nullptr; Named one{n % 3 ? "CA" : "XS"}; k = &one; return a * 1000 + b + (k->Name().starts_with("CA") ? 7 : 0); }
u32 called(u32 n) { u32 r = 0; Event e{[&r](u64 user, int late) { r = u32(user) * 10 + u32(late); }}; e.call(n, 3); return r; }
u32 copies(u32 n) { u8 raw[6] = {1, 2, 3, 4, 5, u8(n)}; std::span<u8> s(raw, n % 6 + 1); std::vector<u8> v{s.begin(), s.end()}; std::set<u32> k{n, 3, 9}; std::vector<u32> w{k.begin(), k.end()}; u32 r = 0; for (u8 x : v) r = r * 7 + x; for (u32 x : w) r = r * 7 + x; return r; }
"#, &["sums", "parts", "either", "called", "copies"]);
}

#[test]
fn stops_and_orders_run_like_the_original() {
    runs_alike(r#"
#include <atomic>
#include <compare>
#include <functional>
#include <list>
#include <memory>
#include <mutex>
#include <condition_variable>
#include <stop_token>
#include <string>
#include <thread>
#include <type_traits>
#include <vector>
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned u32;
enum class State : u32 { None, Pending, Done };
struct Profile { u32 a = 0; bool b = false; float c = 0; auto operator<=>(const Profile&) const = default; };
struct Part { u32 at; }; struct Event { u32 when; Part* const part; };
template <typename A, typename B> struct Alike { static constexpr bool is = !std::is_same_v<A, B>; };
u32 orders(u32 n) { Profile p{n % 3, (n & 1) != 0, float(n % 5)}, q{1, true, 2}; u32 r = p < q ? 1 : 0; r = r * 2 + (p == q); r = r * 2 + (p >= q); auto w = n <=> 40u; return r * 4 + (w < 0 ? 1 : w > 0 ? 2 : 3); }
u32 stops(u32 n) { std::stop_source s; u32 r = n; { std::stop_callback gone(s.get_token(), [&] { r += 1000; }); } std::stop_callback on(s.get_token(), [&] { r = r * 3 + 1; }); s.request_stop(); s.request_stop(); std::stop_callback late(s.get_token(), [&] { r += 7; }); return r; }
u32 empties(u32 n) { std::function<u32()> f; if (n & 1) f = [n] { return n; }; std::unique_ptr<u32> p; if (n & 2) p = std::make_unique<u32>(n); return (f == nullptr) + (p != nullptr) * 2 + (nullptr == p) * 4; }
u32 lists(u32 n) { std::list<u32> l{n, n + 1, n + 2}; auto i = --l.end(); return *i * 10 + *--i; }
u32 kinds(u32 n) { std::atomic<State> s{}; s = State::Pending; if (n & 1) s = State::Done; Part part{n}; const Event e{3, &part}; return u32(s.load()) * 100 + Alike<u32, u8>::is * 10 + Alike<u32, u32>::is + e.part->at + e.when; }
u32 texts(u32 n) { const char* t = n & 1 ? "BE" : "LE"; std::string s = n & 2 ? "on" : "no"; return u32(t[0]) + u32(s[1]); }
"#, &["orders", "stops", "empties", "lists", "kinds", "texts"]);
}

#[test]
fn closures_and_inner_templates_run_like_the_original() {
    runs_alike(r#"
#include <functional>
#include <memory>
#include <new>
#include <vector>
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned u32;
enum class Region { A, B };
struct Base { virtual ~Base() = default; virtual u32 Size() const = 0; };
class Whole { public: Whole(u32 n); u32 Both() const; private: u32 n; template <Region R> class Part; std::shared_ptr<Base> a, b; };
template <Region R> class Whole::Part : public Base { public: explicit Part(Whole& w) : whole(w) {} u32 Size() const override { return R == Region::A ? whole.n : whole.n * 3; } private: Whole& whole; };
Whole::Whole(u32 n) : n(n), a(std::make_shared<Part<Region::A>>(*this)), b(std::make_shared<Part<Region::B>>(*this)) {}
u32 Whole::Both() const { return a->Size() * 100 + b->Size(); }
u32 inner(u32 n) { Whole w(n); return w.Both(); }
u32 again(u32 n) { u32 r = 0; const std::function<u32(u32)> down = [&r, &down](u32 i) { r += i; return i == 0 ? 1u : down(i - 1) + 2; }; return down(n % 9) * 100 + r; }
u32 versions(u32 n) {
    u32 r = n; auto add = [&]<typename T>(T& x) { r = r * 3 + sizeof(T) + u32(x); x = T(x + 1); }; u8 a = u8(n); u16 b = u16(n * 7);
    auto one = [&](u8& x) { add(x); }; auto two = [&](u16& x) { add(x); }; one(a); two(b); one(a); return r + a + b;
}
struct Knot { Knot* me; u32 v; Knot(u32 v) : me(this), v(v) {} ~Knot() { v = 0; } };
u32 places(u32 n) {
    alignas(16) unsigned char room[sizeof(Knot)]; Knot* k = new (room) Knot(n); u32 r = k->v * 2 + (k->me == k); k->~Knot(); u32* p = new (room) u32(n + 4); r = r * 31 + *p;
    u32* many = new u32[n + 2]; for (u32 i = 0; i < n + 2; i++) many[i] = i * n; r += many[n + 1]; delete[] many; auto* one = new u16(7); r += *one; delete one; return r;
}
"#, &["inner", "again", "versions", "places"]);
}

#[test]
#[ignore = "needs Boost: its folder in BOOST"]
fn kept_objects_run_like_the_original() {
    runs_alike(r#"
#include <map>
#include <memory>
#include <optional>
#include <sstream>
#include <string>
#include <variant>
#include <vector>
#include <boost/archive/binary_iarchive.hpp>
#include <boost/archive/binary_oarchive.hpp>
#include <boost/serialization/base_object.hpp>
#include <boost/serialization/binary_object.hpp>
#include <boost/serialization/export.hpp>
#include <boost/serialization/map.hpp>
#include <boost/serialization/shared_ptr.hpp>
#include <boost/serialization/split_member.hpp>
#include <boost/serialization/string.hpp>
#include <boost/serialization/unique_ptr.hpp>
#include <boost/serialization/vector.hpp>
#include <boost/serialization/weak_ptr.hpp>
#include <boost/serialization/version.hpp>
typedef unsigned char u8; typedef unsigned u32;
struct Shape { virtual ~Shape() = default; virtual u32 Size() const = 0; u32 id = 0; template <class A> void serialize(A& ar, const unsigned int) { ar & id; } };
struct Square : Shape { u32 w = 0; u32 Size() const override { return w * w + id; } template <class A> void serialize(A& ar, const unsigned int v) { ar & boost::serialization::base_object<Shape>(*this); ar & w; if (v > 1) ar & more; } u8 more = 3; };
struct Named { std::string name; };
struct Label : Named, Shape { explicit Label(u32 n) : fixed(n) {} const u32 fixed; std::weak_ptr<Label> self; u32 Size() const override { return u32(name.size()) * 100 + fixed + (self.lock().get() == this); }
    template <class A> void serialize(A& ar, const unsigned int) { ar & boost::serialization::base_object<Shape>(*this); ar & name; ar & self; } };
struct Raw { u8 bytes[6] = {}; template <class A> void serialize(A& ar, const unsigned int) { ar & boost::serialization::make_binary_object(bytes, sizeof(bytes)); } };
struct World {
    std::vector<std::shared_ptr<Shape>> all; std::shared_ptr<Shape> best; std::unique_ptr<Square> own; std::map<std::string, u32> names; Raw raw; std::vector<Raw> raws; bool on = false; double real = 0; u32 grid[2][3] = {}; u32 loaded = 0; Square inside; Square* at = nullptr;
    template <class A> void save(A& ar, const unsigned int) const { ar << all; ar << best; ar << own; ar << names; ar << raw; ar << raws; ar << on << real; ar << grid; ar << inside; ar << at; const u32 end = 77; ar << end; }
    template <class A> void load(A& ar, const unsigned int) { ar >> all; ar >> best; ar >> own; ar >> names; ar >> raw; ar >> raws; ar >> on >> real; ar >> grid; ar >> inside; ar >> at; u32 end = 0; ar >> end; loaded = end; }
    BOOST_SERIALIZATION_SPLIT_MEMBER()
};
namespace boost::serialization {
template <class A> void save_construct_data(A& ar, const Label* t, const unsigned int) { ar << t->fixed; }
template <class A> void load_construct_data(A& ar, Label* t, const unsigned int) { u32 n; ar >> n; ::new (t) Label(n); }
}
BOOST_CLASS_VERSION(Square, 2)
BOOST_CLASS_EXPORT(Square)
BOOST_CLASS_EXPORT(Label)
u32 keeps(u32 n) {
    std::stringstream text(std::ios_base::binary | std::ios_base::in | std::ios_base::out);
    {
        World w; for (u32 i = 0; i < n % 5; i++) { if (i % 2) { auto l = std::make_shared<Label>(i * 9); l->name = std::to_string(n * i); l->self = l; w.all.push_back(l); } else { auto s = std::make_shared<Square>(); s->w = n + i; s->id = i; s->more = u8(n); w.all.push_back(s); } }
        if (!w.all.empty()) { w.best = w.all[n % w.all.size()]; w.all.push_back(w.best); } if (n & 1) { w.own = std::make_unique<Square>(); w.own->w = 4; } w.names["a"] = n; w.names["bc"] = 2; w.raw.bytes[n % 6] = 9; w.raws.resize(n % 3); w.on = n & 2; w.real = n / 4.0; w.grid[1][n % 3] = n; w.inside.w = n; w.at = n & 4 ? &w.inside : nullptr;
        boost::archive::binary_oarchive out{text}; out & w;
    }
    World w; w.names["old"] = 1; { boost::archive::binary_iarchive in{text}; in & w; }
    u32 r = w.loaded; for (auto& s : w.all) r = r * 31 + s->Size(); if (w.best) r = r * 31 + w.best->Size() + (w.best == w.all.back()) + u32(w.best.use_count()) * 10; r = r * 31 + (w.own ? w.own->Size() + w.own->more : 5);
    for (auto& [k, v] : w.names) r = r * 31 + u32(k.size()) * v; for (u8 b : w.raw.bytes) r = r * 3 + b; r = r * 31 + u32(w.raws.size()) + w.on + u32(w.real * 4); for (auto& row : w.grid) for (u32 c : row) r = r * 5 + c; return r * 2 + (w.at == &w.inside) + w.inside.w;
}
u32 broken(u32 n) {
    std::stringstream text(std::ios_base::binary | std::ios_base::in | std::ios_base::out); { boost::archive::binary_oarchive out{text}; out << n; } u32 a = 0, b = 0; boost::archive::binary_iarchive in{text}; in >> a;
    try { in >> b; } catch (const std::exception&) { return a * 2 + 1; } return a * 2;
}
"#, &["keeps", "broken"]);
}

#[test]
fn backwards_runs_like_the_original() {
    runs_alike(r#"
#include <algorithm>
#include <deque>
#include <iterator>
#include <list>
#include <map>
#include <string>
#include <vector>
typedef unsigned u32;
u32 rows(u32 n) {
    std::vector<u32> v; for (u32 i = 0; i < n % 7 + 1; i++) v.push_back(i * n % 11); u32 r = 0;
    for (auto it = v.rbegin(); it != v.rend(); ++it) r = r * 31 + *it;
    for (auto it = v.crbegin(); it != v.crend(); it++) r = r * 7 + *it;
    auto hit = std::find_if(v.rbegin(), v.rend(), [](u32 x) { return x % 3 == 1; });
    *v.rbegin() = 5; r += v.back(); r += u32(std::distance(hit, v.rend())) * 1000; if (hit != v.rend()) r += u32(hit.base() - v.begin()); return r;
}
u32 kept(u32 n) {
    std::map<u32, u32> m; std::list<u32> l; std::deque<u32> d; for (u32 i = 0; i < n % 9; i++) { m[i * 5 % 7] = i; l.push_back(i * 3); d.push_front(i); } u32 r = 1;
    for (auto it = m.rbegin(); it != m.rend(); ++it) r = r * 13 + it->first * 5 + it->second;
    for (auto it = l.rbegin(); it != l.rend(); ++it) r = r * 13 + *it; for (auto it = d.rbegin(); it != d.rend(); ++it) r = r * 13 + *it; return r;
}
u32 ends(u32 n) {
    const std::string whole = "name.cia" + std::to_string(n % 3), end = "a1"; return std::equal(end.rbegin(), end.rend(), whole.rbegin()) * 2 + (*whole.rbegin() == '2');
}
"#, &["rows", "kept", "ends"]);
}

#[test]
#[ignore = "needs Boost: its folder in BOOST"]
fn ranges_run_like_the_original() {
    runs_alike(r#"
#include <optional>
#include <boost/icl/interval_map.hpp>
#include <boost/icl/interval_set.hpp>
#include <boost/icl/right_open_interval.hpp>
#include <boost/range/iterator_range.hpp>
typedef unsigned u32;
using Set = boost::icl::interval_set<u32>; using Interval = Set::interval_type;
using Part = boost::icl::right_open_interval<u32>; using Parts = boost::icl::interval_set<u32, std::less, Part>;
struct Id { u32 at = 0; bool operator==(const Id& o) const { return at == o.at; } explicit operator bool() const { return at != 0; } };
using Owners = boost::icl::interval_map<u32, Id, boost::icl::partial_absorber, std::less, boost::icl::inplace_plus, boost::icl::inter_section, Part>;
using Pages = boost::icl::interval_map<u32, int>;
constexpr auto In(const auto& map, const auto& interval) { return boost::make_iterator_range(map.equal_range(interval)); }
struct Region {
    Set free; u32 used = 0;
    std::optional<u32> Take(u32 size) {
        for (const auto& i : free) { if (i.upper() - i.lower() >= size) { Interval got(i.lower(), i.lower() + size); free -= got; used += size; return got.lower(); } }
        return std::nullopt;
    }
    Set Heap(u32 size) {
        Set result; u32 rest = size;
        for (auto it = free.rbegin(); it != free.rend(); ++it) {
            if (it->bounds() != boost::icl::interval_bounds::right_open()) return {};
            if (it->upper() - it->lower() >= rest) { result += Interval(it->upper() - rest, it->upper()); rest = 0; break; }
            result += *it; rest -= it->upper() - it->lower();
        }
        if (rest != 0) return {};
        free -= result; return result;
    }
};
u32 told(const Set& s) { u32 r = 17; for (const auto& i : s) r = (r * 31 + i.lower()) * 31 + i.upper(); return r; }
u32 region(u32 n) {
    Region m; m.free.insert(Interval::right_open(0, 100)); u32 r = m.Take(n % 20 + 1).value_or(999); Interval hole(40, 40 + n % 9);
    if (boost::icl::contains(m.free, hole)) m.free -= hole; r = r * 7 + boost::icl::intersects(m.free, hole); r = r * 31 + told(m.Heap(70)); r = r * 31 + told(m.free);
    m.free += hole; r = r * 31 + told(m.free); r += u32(m.free.size()) + u32(m.free.iterative_size()); m.free.clear(); return r + m.free.empty();
}
u32 parts(u32 n) {
    Parts bad; bad.insert(Part(n % 10, n % 10 + 5)); bad.insert(Part(20, 30)); bad.erase(Part(22, 22 + n % 4)); const Part want(3, 25);
    Parts seen = bad & want; u32 r = 1; for (const auto& i : seen) r = r * 31 + boost::icl::first(i) * 100 + boost::icl::length(i);
    const Parts good = Parts{want} - bad; for (const auto& i : good) r = r * 31 + boost::icl::last_next(i) + boost::icl::length(i & Part(5, 21));
    r = r * 3 + (bad.find(Part(6, 8)) == bad.end()); auto range = bad.equal_range(Part(0, 50)); r = r * 31 + (*range.first == Part(n % 10, n % 10 + 5)); Part none{}; return r * 2 + boost::icl::is_empty(none & want);
}
u32 owners(u32 n) {
    Owners o; o.set({Part(0, 10), Id{1}}); o.set({Part(5, 5 + n % 12), Id{n % 3}}); o.set({Part(10, 20), Id{2}}); o.erase(Part(12, 13)); u32 r = 3;
    for (const auto& [part, id] : In(o, Part(4, 18))) r = (r * 31 + boost::icl::first(part)) * 31 + boost::icl::last_next(part) * 5 + id.at;
    const auto it = o.find(Part(6, 7)); if (it != o.end() && it->second) r += it->second.at * 1000; Parts done; done += Part(1, 3); o -= done; r = r * 2 + boost::icl::contains(o, Part(0, 4)); for (const auto& p : o) r = r * 31 + p.first.lower() + p.second.at; return r;
}
u32 pages(u32 n) {
    Pages p; const auto a = Pages::interval_type::right_open(n % 6, n % 6 + 6), b = Pages::interval_type::right_open(4, 8); p.add({a, 1}); p.add({b, 1}); if (n % 2) p.add({a, -1}); u32 r = 5;
    for (auto& pair : In(p, b)) { const auto i = pair.first & b; r = (r * 31 + boost::icl::first(i)) * 31 + boost::icl::last_next(i) + pair.second * 7; } for (const auto& q : p) r = (r * 31 + q.first.lower()) * 31 + q.first.upper() + q.second; p -= b; return r * 2 + p.empty() + u32(p.iterative_size());
}
"#, &["region", "parts", "owners", "pages"]);
}

#[test]
fn containers_run_like_the_original() {
    runs_alike(r#"
#include <algorithm>
#include <deque>
#include <functional>
#include <list>
#include <map>
#include <memory>
#include <queue>
#include <set>
#include <stack>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <vector>
typedef unsigned u32;
struct Area { u32 base = 0, size = 0; bool used = false; };
struct Id { u32 a; unsigned char b; bool operator==(const Id& o) const { return a == o.a && b == o.b; } };
template <> struct std::hash<Id> { std::size_t operator()(const Id& i) const noexcept { return i.a * 31 + i.b; } };
struct Event { u32 at, order; bool operator<(const Event& o) const { return at != o.at ? at < o.at : order < o.order; } };
struct Later { bool operator()(const Event& a, const Event& b) const { return b < a; } };
struct Shape { u32 w, h; Shape(u32 w, u32 h) : w(w), h(h) {} u32 Size() const { return w * h; } };
u32 ordered(u32 n) {
    std::map<u32, Area> all; all[n * 7 % 13].size = 3; all[n % 5].base = n; all.emplace(4, Area{n, 2, true}); all.insert({9, Area{1, 1}}); all.insert(std::make_pair(9u, Area{8, 8}));
    u32 r = 0; for (auto& [at, area] : all) { r = r * 31 + at + area.base + area.size; area.size += 1; } for (const auto& p : all) r = r * 7 + p.second.size + p.first;
    auto it = all.find(4); if (it != all.end()) { r += it->second.base; it = all.erase(it); if (it != all.end()) r += it->first * 100; }
    auto low = all.lower_bound(n % 11); r += low == all.end() ? 5000 : low->first; auto up = all.upper_bound(3); if (up != all.begin()) { --up; r += up->first; }
    std::map<u32, Area> copy = all; copy.clear(); r += copy.size() + all.size() * 3 + all.count(9) + (all.erase(n % 5) ? 9 : 0); return r + (all.contains(9) ? all.at(9).size : 0);
}
u32 hashed(u32 n) {
    std::unordered_map<std::string, u32> names{{"one", 1}, {"two", 2}}; names["n"] = n; names[std::to_string(n % 3)] += 4; std::string key = "two"; if (names.find(key) == names.end()) return 0;
    std::unordered_map<Id, Shape> shapes; shapes.try_emplace(Id{n, 1}, n, 2u); shapes.emplace(Id{n % 4, 1}, Shape(5, 6)); auto [at, made] = shapes.try_emplace(Id{2, 1}, 7u, 7u); at->second.w += 1;
    std::unordered_set<u32> seen; for (u32 i = 0; i < n; ++i) if (!seen.insert(i * i % 10).second) seen.erase(i % 7);
    u32 r = names["two"] + names.at("n") + names.size() * 10; for (auto& s : shapes) r += s.second.Size() + s.first.a; for (u32 v : seen) r += v; return r * 2 + made + seen.count(4);
}
u32 many(u32 n) {
    std::multimap<u32, u32> all; for (u32 i = 0; i < 9; ++i) all.emplace(i * n % 4, i); u32 r = 0; auto [from, to] = all.equal_range(n % 4); for (auto it = from; it != to; ++it) r = r * 10 + it->second;
    for (auto it = all.begin(); it != all.end();) { if (it->second % 3 == 0) it = all.erase(it); else ++it; } r += all.size() * 1000 + all.count(1);
    std::set<std::pair<u32, u32>> pairs; pairs.insert({n % 3, 2}); pairs.emplace(1u, n % 5); pairs.insert({1, 2}); for (auto& [a, b] : pairs) r = r * 5 + a * 3 + b;
    std::set<u32, std::greater<u32>> down{3, n, 8}; for (u32 v : down) r = r * 3 + v; return r + *down.begin();
}
u32 rows(u32 n) {
    std::list<u32> list; for (u32 i = 0; i < 6; ++i) { list.push_back(i * n); list.push_front(i); } list.remove_if([](u32 v) { return v % 5 == 2; }); auto it = std::find(list.begin(), list.end(), n); if (it != list.end()) { it = list.insert(it, 77u); list.splice(list.begin(), list, it); }
    u32 r = list.front(); for (u32 v : list) r = r * 3 + v; list.pop_back(); r += list.back() + list.size();
    std::deque<u32> deque{1, 2, 3}; deque.push_front(n); deque.push_back(n + 1); deque.pop_front(); deque[1] += 5; for (auto d = deque.begin(); d != deque.end(); ++d) r = r * 3 + *d; deque.erase(deque.begin() + 1); r += deque.back() + deque.front() * deque.size();
    std::queue<Event> queue; queue.push({n, 1}); queue.push(Event{2, 2}); queue.pop(); r += queue.front().at + queue.size(); std::stack<u32> stack; stack.push(4); stack.push(n); r += stack.top(); stack.pop(); return r + stack.top() + stack.empty();
}
u32 queued(u32 n) {
    std::priority_queue<Event, std::vector<Event>, Later> next; for (u32 i = 0; i < 8; ++i) next.push(Event{(i * n + 3) % 7, i}); u32 r = 0; while (!next.empty()) { r = r * 3 + next.top().at * 8 + next.top().order; next.pop(); }
    std::priority_queue<u32> big; big.push(3); big.push(n); big.emplace(9u); return r + big.top() * 5 + big.size();
}
u32 kept(u32 n) {
    std::unordered_map<u32, std::unique_ptr<Shape>> owned; owned.emplace(n, std::make_unique<Shape>(n, 3u)); owned[7] = std::make_unique<Shape>(2u, 2u); Shape* first = owned[n].get(); for (u32 i = 0; i < 50; ++i) owned[i + 100] = nullptr;
    std::vector<Shape> list; list.emplace_back(n, 4u); list.emplace_back(1u, 2u); std::map<std::string, std::vector<u32>> lists; lists["a"].push_back(n); lists["a"].push_back(2); lists["b"].emplace_back(); 
    return first->Size() + list[0].Size() + list.back().h + lists["a"].size() * 10 + lists.begin()->second[0] + lists.size() + (owned.find(120)->second == nullptr);
}
"#, &["ordered", "hashed", "many", "rows", "queued", "kept"]);
}

#[test]
fn texts_run_like_the_original() {
    runs_alike(r#"
#include <format>
#include <string>
#include <string_view>
typedef unsigned u32;
enum class Mode : unsigned char { Off, On = 7 };
u32 sum(std::string_view s) { u32 r = 7; for (char c : s) r = r * 31 + (unsigned char)c; return r; }
u32 numbers(u32 n) { int below = 20 - (int)n * 3; unsigned long long big = n * 0x123456789ull; return sum(std::format("{} {:08x} {:#X} {:+d}|{:<6}|{:^7}|{:*>9}|{:#010b}|{:o}", n, n * 99999, big, below, below, n, below, n, big)); }
u32 reals(u32 n) { float f = n / 7.0f; double d = (n - 11.0) * 1234.5678; return sum(std::format("{} {} {:.3f} {:10.2e} {:g} {:.4} {:08.1f}", f, d, d, d, f, d, d)) + sum(std::format("{} {} {}", n * 1.0, n * 1e20, n * 1e-7f)); }
u32 texts(u32 n) { std::string s(n % 6, 'x'); std::string_view v = s; const char* c = "abc"; char letter = 'a' + n % 20; bool yes = n & 1; return sum(std::format("[{:5}] [{:>5}] {:.2} {} {} {:d} {{{}}} {:-^9}", s, v, c, letter, yes, yes, s, c)); }
u32 placed(u32 n) { return sum(std::format("{1} {0:{2}} {1:0{2}d}", n, n + 1, n % 9)) + sum(std::vformat("{:x}", std::make_format_args(n))) + static_cast<u32>(Mode::On); }
u32 cut(u32 n) { std::string s = "one/two/three"; auto at = s.rfind('/'); std::string end = s.substr(at + 1); auto dot = s.find("two"); s.erase(n % 5, 2); s.insert(1, "--"); s.replace(0, 1, end); s.append(3, 'z'); s += end; s.push_back('!'); return sum(s) + at + dot + (s.find('q') == std::string::npos) + s.find_first_of("tw", n % 4) + (s.starts_with("three") ? 100 : 0) + s.compare("three"); }
"#, &["numbers", "reals", "texts", "placed", "cut"]);
}

#[test]
fn threads_run_like_the_original() {
    runs_alike(r#"
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <functional>
#include <mutex>
#include <shared_mutex>
#include <thread>
#include <queue>
typedef unsigned u32;
struct Worker {
    std::mutex m; std::condition_variable called; std::queue<u32> todo; std::thread runs; u32 sum = 0; bool over = false;
    void Run() { while (true) { std::unique_lock lock(m); called.wait(lock, [this] { return over || !todo.empty(); }); if (todo.empty()) return; sum += todo.front() * 3; todo.pop(); } }
    void Start() { runs = std::thread(&Worker::Run, this); }
    void Add(u32 v) { { std::lock_guard<std::mutex> lock(m); todo.push(v); } called.notify_one(); }
    u32 End() { { std::scoped_lock lock(m); over = true; } called.notify_all(); runs.join(); return sum + runs.joinable(); }
};
u32 worked(u32 n) { Worker w; w.Start(); for (u32 i = 0; i < n; ++i) w.Add(i); return w.End(); }
u32 counted(u32 n) { std::recursive_mutex a, b; u32 all = 0; auto run = [&] { for (u32 i = 0; i < n * 10; ++i) { std::scoped_lock both(a, b); std::lock_guard again(a); all += 1; } }; std::thread one(run), two(run); one.join(); two.join(); std::unique_lock later(a, std::defer_lock); all += later.owns_lock(); later.lock(); return all + later.owns_lock() * 100; }
u32 timed(u32 n) {
    using namespace std::chrono; auto start = steady_clock::now(); std::this_thread::sleep_for(milliseconds(1)); auto took = steady_clock::now() - start; u32 r = took >= microseconds(900) && took < seconds(5);
    std::mutex m; std::condition_variable c; std::unique_lock<std::mutex> lock(m); r += c.wait_for(lock, microseconds(n)) == std::cv_status::timeout; r += c.wait_for(lock, microseconds(5), [&] { return n > 5; }) * 10;
    milliseconds ms(n * 1234); seconds s = duration_cast<seconds>(ms); nanoseconds ns = ms + s; ns += microseconds(n); duration<double> d = ns; return r * 1000 + u32(s.count()) + u32(ns.count() / 1000) + u32(d.count() * 8) + (ms > s) + u32((ms * 3).count()) + u32(duration_cast<minutes>(ns).count());
}
struct Event {
    std::condition_variable c; std::mutex m; std::atomic<bool> set{false};
    template <class T> bool Until(const T& when) { std::unique_lock lock{m}; if (!c.wait_until(lock, when, [this] { return set.load(); })) return false; set = false; return true; }
    void Set() { std::lock_guard lock{m}; if (!set) { set = true; c.notify_one(); } }
};
u32 until(u32 n) {
    using namespace std::chrono; Event e; u32 r = e.Until(steady_clock::now() + microseconds(300)); if (n % 2) e.Set(); r = r * 2 + e.Until(steady_clock::now() + microseconds(300));
    std::thread t([&] { e.Set(); }); r = r * 2 + e.Until(steady_clock::now() + seconds(20)); t.join();
    std::mutex m; std::condition_variable c; std::unique_lock<std::mutex> lock(m); return r * 2 + (c.wait_until(lock, system_clock::now() + microseconds(200)) == std::cv_status::timeout);
}
"#, &["worked", "counted", "timed", "until"]);
}

#[test]
fn versions_run_like_the_original() {
    runs_alike(r#"
#include <array>
#include <functional>
#include <memory>
#include <type_traits>
#include <bit>
typedef unsigned u32;
struct Keep {}; struct Swap {};
using Native = std::conditional_t<std::endian::native == std::endian::little, Keep, Swap>;
template <std::size_t At, std::size_t Bits, typename T, typename End = Native> struct Part {
    u32 all; constexpr void Assign(const T& v) { all = (all & ~(((1u << Bits) - 1) << At)) | (u32(v) << At); } constexpr operator T() const { return T((all >> At) & ((1u << Bits) - 1)); }
};
union Reg { u32 raw; Part<0, 4, u32> low; Part<4, 4, u32> high; Part<8, 1, u32> on; };
u32 parted(u32 n) { Reg r; r.raw = n * 77; r.low.Assign(n & 15); if (r.on) r.high.Assign(3); return r.raw + r.high; }

template <typename T> struct Result { T value; Result(T v) : value(v) {} T Get() const { return value; } };
Result<std::size_t> sized(u32 n) { return n * 2; }
Result<unsigned long long> sized2(u32 n) { return sized(n).Get() + 1; }
template <typename T, bool Ranged> struct Setting { T now; explicit Setting(T v) : now(v) {} virtual ~Setting() = default; virtual T Value() const { return now; } virtual void Set(T v) { now = v; } };
template <typename T, bool Ranged> struct Switch : Setting<T, Ranged> { T other{}; bool global = true; Switch(T a, T b) : Setting<T, Ranged>(a), other(b) {} T Value() const override { return global ? this->now : other; } };
template <typename Self> struct Frame { virtual ~Frame() = default; virtual u32 Run(u32 n) { return static_cast<Self*>(this)->Step(n) + 1; } };
struct Real : Frame<Real> { u32 k = 3; u32 Step(u32 n) { return n * k; } };
struct Other : Frame<Other> { u32 Step(u32 n) { return n + 9; } u32 Run(u32 n) override { return Step(n) * 2; } };
u32 tables(u32 n) { Switch<u32, false> a(n, 5); Switch<bool, true> b(n & 1, true); Setting<u32, false>& s = a; s.Set(n + 2); a.global = n % 3 == 0; b.global = n % 2; std::unique_ptr<Frame<Real>> r = std::make_unique<Real>(); Other o; Frame<Other>* p = &o; return s.Value() + b.Value() * 100 + r->Run(n) + p->Run(n) + u32(sized2(n).Get()); }

struct Context {
    u32 sum = 0;
    struct Back { virtual ~Back() = default; virtual void Wake(Context& c) = 0; };
    template <typename F> struct Async : Back { F f; explicit Async(F f_) : f(f_) {} void Wake(Context& c) override { f(c); c.sum += 1; } };
    std::shared_ptr<Back> kept;
    template <typename A, typename B> void Run(A a, B b) { u32 got = a(*this); kept = std::make_shared<Async<B>>(b); if (got > 4) kept->Wake(*this); }
};
template <typename R> struct Once {
    struct Base { virtual ~Base() = default; virtual R operator()() = 0; };
    template <typename F> struct Call final : Base { F f; Call(F&& g) : f{std::move(g)} {} R operator()() override { return f(); } };
    std::unique_ptr<Base> call;
    template <typename F> Once(F&& f) : call{std::make_unique<Call<F>>(std::move(f))} {}
    R operator()() const { return (*call)(); }
};
u32 kept(u32 n) { Context c; u32 k = n * 2; c.Run([k](Context& x) { x.sum += k; return k; }, [n](Context& x) { x.sum += n * 100; }); c.Run([](Context&) { return 9u; }, [&k](Context& x) { x.sum ^= k; ++k; }); u32 at = n; Once<u32> next([at]() mutable { at += 3; return at; }); next(); return c.sum + k + next() * 7 + at; }

struct Mark {};
template <class T> struct Box { T v{}; Box() = default; template <class... X> Box(Mark, X&&... x) : v(x...) {} explicit Box(T k, T m = 4) : v(k + m) {} };
template <class T> struct Wide : Box<T> { using Box<T>::Box; T q = 7; };
template <class T> struct Whole : Wide<T> { using Wide<T>::Wide; Whole(const char* c) : Wide<T>(Mark{}, T(c[0])) {} };
struct Plain : Box<u32> { using Box::Box; u32 more = 2; };
u32 taken(u32 n) { Whole<u32> a(n), b("x"), c(n, 1u); Wide<u32> d(Mark{}, n * 5); Plain e(n + 1), f; return a.v + b.v * 3 + c.v + c.q + d.v + e.v * e.more + f.v; }

template <bool Up, int By> void move(u32& a, const u32& b) { a = Up ? a + b * By : a - b * By; }
using Mover = void (*)(u32&, const u32&);
static constexpr std::array<Mover, 4> MOVES = { move<true, 1>, move<false, 2>, nullptr, move<true, 7>, };
u32 moved(u32 n) { u32 a = 1000; if (Mover m = MOVES[n % 4]) m(a, n); return a; }
"#, &["parted", "tables", "kept", "moved", "taken"]);
}

#[test]
fn odd_corners_run_like_the_original() {
    runs_alike(r#"
#include <array>
#include <map>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <tuple>
#include <vector>
#include <cstdlib>
typedef unsigned u32; typedef unsigned char u8;
static u32 seen = 0;
#define SURE(a) do if (!(a)) [[unlikely]] { [&]() { seen += 7; }(); } while (0)
u32 sure(u32 n) { u32 k = n; SURE(k % 3 == 0); SURE([&]() { return ++k; }() % 2); return seen + k; }

u32 local(u32 n) { enum Kind : u32 { POSITION = 1, COLOR = 5, VIEW = 9 }; struct Info { enum Sort { FLAT = 2, ROUND = 6 }; Sort sort; u32 at; }; std::map<u32, std::pair<Kind, u32>> all = {{0, {POSITION, 1}}, {1, {COLOR, 2}}, {2, {VIEW, 3}}}; Info i{Info::ROUND, n}; const auto& [k, v] = all[n % 3]; return k * 10 + v + i.sort * i.at; }

struct File { std::string name, mode; int flags; File(const std::string& n, const char m[], int f = 3) : name(n), mode(m), flags(f) {} };
static const char* told(u32 n) { return n % 2 ? "odd" : "even"; }
u32 letters(u32 n) { std::string_view v = "a/b/c"; u32 i = 5; while (i > 0 && v[i - 1] != '/') --i; auto f = std::make_unique<File>("x" + std::to_string(n), "wb"); std::string t{told(n)}; if (std::string(n % 3 ? "boss/" : "user/")[0] == 'b') i += 40; std::string one{'q'}; if (f->mode.find('w') != std::string::npos) i += 10; return i + u32(f->name.size()) + f->flags + u32(t.size()) * 100 + v[n % 5] + one[0]; }

u32 walked(u32 n) { std::vector<u8> v(n % 9 + 1, 2); u32 r = 0; std::vector<u8>::iterator at = v.begin(); while (at != v.end()) { r += *at++; } const std::vector<u8>& c = v; for (auto it = c.begin(); it != c.end(); ++it) r += *it; for (auto it = v.cbegin(); it < v.cend(); ++it) r ^= *it; return r; }

struct Reader { u32 at = 0; std::vector<u8> all{1, 2, 131, 4}; template <typename T> std::optional<T> Read() { if (at >= all.size()) return {}; return T(all[at++]); } u32 Number() { u32 data = 0; std::optional<u8> x; while ((x = Read<u8>())) { data += *x & 127; if (*x & 128) break; } return data; } };
u32 maybe(u32 n) { Reader r; r.at = n % 6; std::optional<u32> id; if (n % 2) id = n; u32 k = r.Number(); if (id == n) k += 100; if (id != 3u) k += 1000; return k + id.value_or(5); }

std::vector<u8> body(u32 n) { return std::vector<u8>(n % 7, u8(n)); }
u32 total(std::span<const u8> s) { u32 r = 0; for (u8 b : s) r += b; return r; }
struct Kernel_ { u32 last = 0; u32 Add(u32 v) { last += v; return v * 3 + 1; } };
struct Under { Kernel_* k; u32 sum = 0; void Push(u32 a) { sum = sum * 3 + a; } void Push(u32 a, u32 b) { Push(a); Push(b); } template <typename... T> void All(T... t) { Push(k->Add(u32(t))...); } };
struct Over : Under { template <typename... T> void Some(T... t) { this->Push(this->k->Add(t)...); Push(sum); } };
u32 pushed(u32 n) { Kernel_ k; Over o; o.k = &k; o.All(n); o.All(n, u8(n)); o.Some(n, 2u); return o.sum + k.last + total(body(n)); }

template <typename... T> u32 counted() { constexpr std::size_t count = sizeof...(T); std::array<bool, count> is{{std::is_pointer_v<T>...}}; std::array<std::size_t, count> size{{sizeof(T)...}}; u32 r = 0; for (std::size_t i = 0; i < count; ++i) r += u32(size[i]) * (is[i] ? 100 : 1); return r; }
u32 packs(u32 n) { return n + counted<>() + counted<u8>() * 10 + counted<u32, u8*>(); }

struct Host { u32 v; void Do(u32& r) { r += v; } void Twice(u32& r) { r += v * 2; } };
template <typename Self> using Handler = void (Self::*)(u32&);
using Invoke = void(Host* h, Handler<Host> f, u32& r);
struct Entry { u32 id; Handler<Host> f; const char* name; };
static void invoke(Host* h, Handler<Host> f, u32& r) { (h->*f)(r); }
u32 handled(u32 n) { Host h{n}; Invoke* i = invoke; static const Entry all[] = {{1, &Host::Do, "do"}, {2, &Host::Twice, "twice"}, {3, nullptr, "none"}}; u32 r = 0; for (const Entry& e : all) if (e.f) i(&h, e.f, r); return r; }

struct Thing { u32 v; }; enum class Status { Ok, Bad };
std::tuple<Status, std::shared_ptr<Thing>> found(u32 n) { if (n % 2) return {Status::Bad, nullptr}; auto t = std::make_shared<Thing>(); t->v = n; return {Status::Ok, t}; }
std::pair<std::optional<Thing>, Status> held(u32 n) { Thing t{n * 2}; if (n % 3) return std::make_pair(std::move(t), Status::Ok); return std::make_pair(std::optional<Thing>{}, Status::Bad); }
u32 pairs(u32 n) { auto [s, t] = found(n); auto h = held(n); return (s == Status::Ok ? t->v : 77) + (h.first ? h.first->v : 9) + u32(h.second) * 1000; }

struct Out { virtual ~Out() = default; virtual u32 Write(u32 n) = 0; }; struct Color : Out { u32 Write(u32 n) override { return n + 1; } }; struct Plain : Out { u32 Write(u32 n) override { return n * 2; } };
struct Both { Color c; Plain p; u32 r = 0; template <typename F> void Each(F f) { f(c); f(p); f(static_cast<Out&>(c)); } u32 Run(u32 n) { Each([&](Out& o) { r += o.Write(n); }); return r; } };
u32 parts(u32 n) { Both b; return b.Run(n); }
"#, &["sure", "local", "letters", "walked", "maybe", "pushed", "packs", "handled", "pairs", "parts"]);
}

#[test]
fn deduced_types_run_like_the_original() {
    runs_alike(r#"
#include <cstdint>
#include <memory>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>
#include <variant>
#include <vector>
typedef unsigned u32; typedef unsigned char u8; typedef signed char s8;
template <typename T> struct V2 { T x, y; constexpr V2() = default; constexpr V2(const T& a, const T& b) : x(a), y(b) {}
  constexpr V2<decltype(T{} + T{})> operator+(const V2& o) const { return {x + o.x, y + o.y}; }
  constexpr V2<decltype(-T{})> operator-() const { return {-x, -y}; }
  template <typename V> constexpr V2<decltype(T{} * V{})> operator*(const V& f) const { return {x * f, y * f}; }
  constexpr T Sum() const { return x + y; } };
template <typename T> constexpr decltype(T{} * T{} + T{} * T{}) Dot(const V2<T>& a, const V2<T>& b) { return a.x * b.x + a.y * b.y; }
template <typename T> constexpr V2<decltype(T{} * T{} - T{} * T{})> Cross(const V2<T>& a, const V2<T>& b) { return {a.x * b.y - a.y * b.x, a.x}; }
template <typename T> constexpr V2<T> Make(const T& x, const T& y) { return V2<T>{x, y}; }
template <typename X> V2<int> operator/(const V2<X>& a, int b) { return {a.x / b, a.y / b}; }
template <typename X> constexpr decltype((X{} * int{} + X{} * int{}) / 256) Mid(const X& a, const X& b, u8 t) { return (a * (256 - t) + b * t) / 256; }
u32 vectors(u32 n) { V2<float> a(n * 0.5f, 2.f), b(3.f, n * 1.f); auto c = Cross(a, b); auto d = a + b; auto e = -d * 2.f; V2<u8> p(u8(n), 7); auto q = p + p; return u32(Dot(a, b) + c.Sum() + d.Sum() - e.Sum()) + u32(q.x) + Make(n, 2u).Sum() + u32(Mid(p, V2<u8>(1, 2), 9).x); }

namespace detail { template <class Func> struct Helper { explicit Helper(Func&& f) : func(std::move(f)) {} ~Helper() { if (on) func(); } void Cancel() { on = false; } Func func; bool on = true; };
template <class Func> Helper<Func> Later(Func&& f) { return Helper<Func>(std::forward<Func>(f)); } }
u32 leaves(u32 n) { u32 r = n; { auto a = detail::Later([&]() { r = r * 2 + 1; }); auto b = detail::Later([&] { r += 5; }); if (n % 2) b.Cancel(); r += 3; } return r; }

struct Svc { u32 all = 0; u32 r[4]{}; u32 Set(u32 a, int b) { all += a * 2 + b; return all; } void Plain(u32 a) { all ^= a; }
  template <auto F, typename... T> void Wrap(T... t) { Call(F, t...); }
  template <typename R, typename... T> void Call(R (Svc::*f)(T...), T... t) { if constexpr (std::is_void_v<R>) (this->*f)(t...); else r[0] = (this->*f)(t...); } };
u32 wrapped(u32 n) { Svc s; s.Call(&Svc::Set, n, 3); s.Call(&Svc::Plain, n * 7); using Fn = void (Svc::*)(); struct Def { Fn f; const char* name; }; return s.all * 3 + s.r[0]; }

enum class State : u8 { Off, On, Lost = 200 }; struct Client { State state = State::Off; u32 at = 0; };
u32 states(u32 n) { std::vector<Client> all(4); for (u32 i = 0; i < 4; ++i) { all[i].state = i < n % 5 ? State::On : State::Lost; } u32 r = 0; for (auto& c : all) { switch (c.state) { case State::On: r += 1; break; case State::Lost: r += u32(c.state); break; default: r += 1000; } } return r; }

struct Kernel_ { u32 next = 40; }; struct Object { Kernel_& k; u32 id; explicit Object(Kernel_& kernel) : k(kernel), id(kernel.next++) {} virtual ~Object() = default; virtual u32 Kind() const = 0; };
struct Wait : Object { using Object::Object; u32 waits = 1; virtual bool Should() const = 0; }; struct Event final : Wait { std::string name; explicit Event(Kernel_& kernel) : Wait(kernel) {} u32 Kind() const override { return 3; } bool Should() const override { return id % 2; } };
u32 bases(u32 n) { Kernel_ k; k.next += n; Event e(k), f(k); Wait* w = &f; return e.id * 100 + f.id + w->Kind() + (w->Should() ? 7 : 0) + k.next; }

template <class... Ts> struct overload : Ts... { using Ts::operator()...; }; template <class... Ts> overload(Ts...) -> overload<Ts...>;
using Any = std::variant<u8, u32, std::string, std::vector<u8>>;
u32 visited(u32 n) { std::vector<Any> all{u8(n), n * 300, std::string(n % 4, 'x'), std::vector<u8>(n % 6)}; u32 r = 0; for (Any& a : all) { r = r * 3 + std::visit(overload{[&](u8& v) { return u32(v) + 1; }, [&](u32& v) { return v ^ r; }, [&](std::string& s) { return u32(s.size()); }, [&](std::vector<u8>& s) { return u32(s.size()) * 2; }}, a); } if (auto* p = std::get_if<u32>(&all[1])) r += *p; all[0] = std::string("zz"); return r + u32(all[0].index()) + u32(std::holds_alternative<std::string>(all[0])) + u32(std::get<std::string>(all[0]).size()); }

struct Fail : std::exception { std::string why; explicit Fail(std::string w) : why(std::move(w)) {} const char* what() const noexcept override { return why.c_str(); } };
u32 thrown(u32 n) { try { if (n % 2) throw Fail("does not end"); return 1; } catch (const Fail& f) { return u32(f.why.size()); } }
"#, &["vectors", "leaves", "wrapped", "states", "bases", "visited", "thrown"]);
}

#[test]
fn leftovers_run_like_the_original() {
    runs_alike(r#"
#include <chrono>
#include <map>
#include <memory>
#include <span>
#include <string>
#include <vector>
typedef unsigned char u8; typedef unsigned int u32; typedef unsigned long long u64;
namespace {
struct Element { u64 id; u64 time; };
std::vector<Element> gathered(const std::map<u64, u64>& db) { std::vector<Element> all; for (auto& [id, time] : db) { if (id != 0) { all.push_back(Element{id, time}); } } return all; }
}
u32 played(u32 n) { std::map<u64, u64> db; for (u32 i = 0; i < n % 9; i++) db[i * n % 7] = i; u32 r = 0; for (const auto& e : gathered(db)) r = r * 31 + u32(e.id * 5 + e.time); return r; }
u32 root(u32 n) {
    u32 ret, kind = n % 7;
    const u32* from;
    static const u32 table[2] = {11, 22};
    if (kind & 4) {
        if (kind & 1) { ret = kind + 100; from = &table[0]; }
        else if ((kind & 2) == 0) {
        copy:
            from = &table[1];
            ret = 7;
        } else {
        invalid:
            from = &n;
            ret = 9;
        }
        return ret * 1000 + *from;
    }
    if (kind == 1) goto copy;
    if (kind == 2) goto invalid;
    [[maybe_unused]] char type;
    type = 'x';
    return kind + u32(type);
}
struct Wakes { virtual ~Wakes() = default; virtual u32 Wake(u32 n) = 0; };
class Arbiter { public: Arbiter(u32 a); u32 Run(u32 n); u32 own; private: class Callback; std::shared_ptr<Callback> callback; };
class Arbiter::Callback : public Wakes { public: explicit Callback(Arbiter& p) : parent(p) {} Arbiter& parent; u32 Wake(u32 n) override { return parent.own * n; } };
Arbiter::Arbiter(u32 a) : own(a), callback(std::make_shared<Callback>(*this)) {}
u32 use(std::shared_ptr<Wakes> w, u32 n) { return w->Wake(n); }
u32 Arbiter::Run(u32 n) { return use(callback, n); }
u32 waked(u32 n) { auto a = std::make_unique<Arbiter>(n % 13); return a->Run(n % 17); }
struct File { File() = default; File(const std::string& name, const char mode[], int flags = 3) : size(u32(name.size()) * 10 + u8(mode[0]) + flags) {} u32 size = 0; };
u32 opened(u32 n) { std::string name(n % 5, 'a'); auto f = std::make_unique<File>(name, "rb"); File g{name, "wb"}; return f->size * 3 + g.size; }
u32 timed(u32 n) { using namespace std::chrono_literals; auto a = 30s; auto b = 250ms; std::chrono::milliseconds all = a * (n % 5) + b; return u32(all.count()) + u32(std::chrono::duration_cast<std::chrono::seconds>(all) > 40s); }
struct Signer { std::vector<u8> Body() const { return {1, 2, u8(own)}; } u32 own; u32 Sum(std::span<const u8> d) const { u32 r = 0; for (u8 b : d) r = r * 7 + b; return r; } u32 Sign() const { return Sum(Body()); } };
std::vector<short> popped(u32 n) { return std::vector<short>(n % 6, short(n)); }
u32 views(u32 n) { Signer s{n}; std::vector<short> in{popped(n)}; u32 r = u32(in.size()); for (short v : in) r = r * 3 + u32(v); return r + s.Sign(); }
"#, &["played", "root", "waked", "opened", "timed", "views"]);
}

#[test]
fn objects_know_their_own_address() {
    runs_alike(r#"
#include <functional>
#include <memory>
#include <string>
#include <vector>
typedef unsigned char u8; typedef unsigned int u32; typedef unsigned long long u64;
struct System;
struct Part { System& system; u32 n; Part(System& s, u32 a) : system(s), n(a) {} u32 Get() const; };
struct Base { Base* me; u32 b; Base(u32 v) : me(this), b(v) {} virtual ~Base() = default; virtual u32 Kind() const { return 1; } bool Same() const { return me == this; } };
struct System : Base {
    u32 value; Part part; std::unique_ptr<Part> far; std::function<u32(u32)> add; Part last{*this, 5}; System* own = this;
    explicit System(u32 v) : Base(v + 1), value(v), part(*this, v * 2), far(std::make_unique<Part>(*this, v * 3)) { add = [this](u32 x) { return value + x; }; value += Kind(); }
    u32 Kind() const override { return 10; }
    u32 Sum() { value += 1; return part.Get() + far->Get() * 3 + last.Get() * 5 + add(7) + (own == this) * 100 + Same() * 1000 + me->Kind() * 10000; }
};
u32 Part::Get() const { return n + system.value; }
struct Plain { u32 a = 3; u32 b = a * 2; };
struct Holder { Plain plain; System inner; std::string name; Holder(u32 n, std::string s) : inner(n), name(std::move(s)) { if (n == 3) return; name += "x"; } Holder() : Holder(9, "nine") {} };
struct Flat { u32 a, b; Flat(u32 x, u32 y) : a(x), b(y) {} Flat(u32 x) : Flat(x, x * 2) { b += 1; } };
struct Early { System system{4}; int* p = nullptr; };
u32 local(u32 n) { System s(n); u32 r = s.Sum(); { System t{n + 1}; r = r * 3 + t.Sum(); } return r; }
u32 shared(u32 n) { auto s = std::make_shared<System>(n); std::shared_ptr<System> t(new System(n + 5)); System* raw = new System(n); u32 r = s->Sum() * 7 + t->Sum() * 3 + raw->Sum(); delete raw; return r; }
u32 held(u32 n) { Holder h(n % 5, "ab"); Holder g; auto e = std::make_unique<Early>(); return h.inner.Sum() * 5 + g.inner.Sum() * 3 + e->system.Sum() + u32(h.name.size() * 1000 + g.name.size()) + h.plain.b + Flat(n).b; }
System global(12);
u32 lasting(u32 n) { static System kept(n); return kept.Sum() + global.Sum() * 3; }
"#, &["local", "shared", "held", "lasting"]);
}

#[test]
fn small_things_run_like_the_original() {
    runs_alike(r#"
#include <algorithm>
#include <array>
#include <cctype>
#include <deque>
#include <functional>
#include <list>
#include <map>
#include <memory>
#include <string>
#include <tuple>
#include <unordered_map>
#include <utility>
#include <vector>
typedef unsigned u32; typedef unsigned char u8; typedef unsigned long long u64; typedef short s16;
u32 chain(u32 n) { std::array<u8, 3> a{}, b{}, c{u8(n), 2, 3}; a = b = c; std::string s, t; s = t = "ab"; std::shared_ptr<int> p, q; p = q = std::make_shared<int>(n); u32 i, j; i = j = n + 1; s += t += "c"; return a[0] + b[1] + u32(s.size()) + *p + (p == q) + i + j; }

struct Cache { std::array<std::vector<u8>, 4> all; std::list<std::pair<u32, std::size_t>> order;
  std::pair<bool, std::vector<u8>&> request(u32 key) { auto i = std::find_if(order.cbegin(), order.cend(), [&key](const auto& el) { return el.first == key; }); if (i == order.cend()) { std::size_t next = order.size(); if (next >= 4) { next = order.back().second; order.pop_back(); } order.push_front(std::make_pair(key, next)); return std::pair<bool, std::vector<u8>&>(false, all[next]); } if (i != order.cbegin()) { auto back = *i; order.erase(i); order.push_front(back); return std::pair<bool, std::vector<u8>&>(true, all[back.second]); } return std::pair<bool, std::vector<u8>&>(true, all[i->second]); } };
u32 cached(u32 n) { static Cache c; auto [had, data] = c.request(n % 6); if (!had) data.assign(n % 5 + 1, u8(n)); data.push_back(1); return u32(data.size()) * 2 + had; }

struct Region_ { virtual ~Region_() = default; virtual u32 At(u32 a) = 0; };
class Memory { public: enum class Region { A, B, C }; explicit Memory(u32 n); u32 Read(u32 a); private: template <Region R> class Part; struct Impl; std::unique_ptr<Impl> impl; };
struct Memory::Impl { u32 base; std::shared_ptr<Region_> a, b; explicit Impl(u32 n); u32 Of(Region r, u32 at) { return base * (u32(r) + 2) + at; } };
template <Memory::Region R> class Memory::Part : public Region_ { public: explicit Part(Impl& i) : impl(i) {} u32 At(u32 a) override { return impl.Of(R, a); } private: Impl& impl; };
Memory::Impl::Impl(u32 n) : base(n), a(std::make_shared<Part<Region::A>>(*this)), b(std::make_shared<Part<Region::C>>(*this)) {}
Memory::Memory(u32 n) : impl(std::make_unique<Impl>(n)) {}
u32 Memory::Read(u32 a) { return impl->a->At(a) * 100 + impl->b->At(a); }
u32 regions(u32 n) { Memory m(n); return m.Read(n % 7); }

template <typename T> struct Factory { virtual ~Factory() = default; virtual std::unique_ptr<T> Create(u32 n) = 0; };
template <typename T> using FactoryListType = std::unordered_map<std::string, std::shared_ptr<Factory<T>>>;
template <typename T> struct FactoryList { static FactoryListType<T> list; }; template <typename T> FactoryListType<T> FactoryList<T>::list;
template <typename T> void Register(const std::string& name, std::shared_ptr<Factory<T>> f) { auto pair = std::make_pair(name, std::move(f)); FactoryList<T>::list.insert(std::move(pair)); }
struct Button { virtual ~Button() = default; virtual u32 Get() const { return 5; } }; struct Red : Button { u32 v; explicit Red(u32 n) : v(n) {} u32 Get() const override { return v * 2; } };
struct RedMaker : Factory<Button> { std::unique_ptr<Button> Create(u32 n) override { return std::make_unique<Red>(n); } };
template <typename T> std::unique_ptr<T> CreateOne(const std::string& name, u32 n) { const auto& list = FactoryList<T>::list; const auto at = list.find(name); if (at == list.end()) return std::make_unique<T>(); return at->second->Create(n); }
u32 made(u32 n) { if (n == 0) Register<Button>("red", std::make_shared<RedMaker>()); return CreateOne<Button>("red", n)->Get() + CreateOne<Button>("blue", n)->Get(); }

struct Bits { u32 all = 0; struct Ref { u32& at; u32 mask; operator bool() const { return at & mask; } Ref& operator=(bool on) { at = on ? at | mask : at & ~mask; return *this; } }; Ref operator[](u32 i) { return Ref{all, 1u << i}; } const Ref operator[](u32 i) const { return (*const_cast<Bits*>(this))[i]; } };
u32 bits(u32 n) { Bits b; b[n % 32] = true; b[3] = true; const Bits& c = b; const u32 count = n * 9; const u64 mask = (count >= 64 ? ~0ULL : (1ULL << count) - 1) << (n % 5); return b.all + c[3] * 7 + u32(mask >> 7); }

struct Reader { virtual ~Reader() = default; virtual u32 Read(u32 n) { return n; } }; struct Artic : Reader { u32 cache = 3; u32 Read(u32 n) override { return n + cache; } void Clear() { cache = 0; } }; struct Holder { std::unique_ptr<Reader> r; explicit Holder(std::unique_ptr<Reader>&& r_) : r(std::move(r_)) {} };
u32 readers(u32 n) { std::shared_ptr<Reader> main; auto a = std::make_shared<Artic>(); main = a; u32 r = main->Read(n); std::static_pointer_cast<Artic>(main)->Clear(); static_cast<Artic*>(main.get())->cache += 1; Holder h(std::make_unique<Artic>()); return r * 100 + main->Read(n) + h.r->Read(1); }

struct Name { char16_t name[7]; u32 zero; }; struct Room { enum class State { In, Out }; template <typename T> using Callback = std::shared_ptr<std::function<void(const T&)>>; std::vector<Callback<State>> all; Callback<State> Bind(std::function<void(const State&)> f) { all.push_back(std::make_shared<std::function<void(const State&)>>(f)); return all.back(); } };
u32 texts(u32 n) { static const Name user{{u"AZAHAR"}, 4}; std::string s = "ab12c3"; std::deque<std::array<s16, 2>> d; for (u32 i = 0; i < n % 4; ++i) d.push_back({s16(i), s16(n)}); std::vector<std::array<s16, 2>> v(d.begin(), d.end()); std::vector<u8> b; b = {u8(n), 7}; std::vector<s16> one{s16(n)}; Room r; u32 seen = 0; auto h = r.Bind([&](const Room::State& s) { seen += u32(s) + 1; }); (*h)(Room::State::Out); return user.name[n % 7] + u32(std::count_if(s.begin(), s.end(), ::isdigit)) + u32(v.size()) * 3 + b[1] + one[0] + seen + (v.empty() ? 0 : v.back()[1]); }
u32 bytes(u32 n) { char raw[4] = {char(200 + n % 50), char(255), 'a', 0}; std::string s(raw); s += char(128 + n % 90); s.push_back(char(0xC3)); std::string t(raw, 2), u(n % 4, char(0xFE)), v{char(0xE9)}; t = raw; u = char(0x90); std::string w = "\xff\x01" + s + char(0xAA) + raw; u32 r = 0; for (char c : w + t + u + v) r = r * 31 + u8(c); return r + u32(w.size()) + (s < t) + u32(w.find(char(0xAA))); }
"#, &["bytes", "chain", "cached", "regions", "made", "bits", "readers", "texts"]);
}

#[test]
fn odds_and_ends_run_like_the_original() {
    runs_alike(r#"
#include <algorithm>
#include <functional>
#include <future>
#include <initializer_list>
#include <list>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <tuple>
#include <unordered_map>
#include <utility>
#include <variant>
#include <vector>
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned u32; typedef unsigned long long u64;
template <class T> struct Maker { virtual ~Maker() = default; virtual T Make(u32 n) = 0; };
template <class T> struct Makers { static std::unordered_map<std::string, std::shared_ptr<Maker<T>>> list; };
template <class T> std::unordered_map<std::string, std::shared_ptr<Maker<T>>> Makers<T>::list;
template <class T> void Add(const std::string& name, std::shared_ptr<Maker<T>> m) { Makers<T>::list.emplace(name, std::move(m)); }
template <class T> void Drop(const std::string& name) { Makers<T>::list.erase(name); }
struct Twice : Maker<u32> { u32 Make(u32 n) override { return n * 2; } };
struct Pairs : Maker<std::tuple<u32, bool>> { std::tuple<u32, bool> Make(u32 n) override { return {n + 1, n % 2 == 0}; } };
u32 makers(u32 n) {
    Add<u32>("a", std::make_shared<Twice>()); Add<std::tuple<u32, bool>>("b", std::make_shared<Pairs>());
    auto [x, y] = Makers<std::tuple<u32, bool>>::list["b"]->Make(n); u32 r = Makers<u32>::list["a"]->Make(n) + x * 7 + y + u32(Makers<u32>::list.size());
    Drop<u32>("a"); return r * 10 + u32(Makers<u32>::list.size());
}
template <class T> struct Stream { T* at; u32 left; Stream(T* a, u32 n) : at(a), left(n) {} u32 Next() { left--; return *at++; } };
u32 streams(u32 n) { u8 a[3] = {u8(n), 2, 3}; const u8 b[2] = {9, u8(n + 1)}; Stream<u8> s(a, 3); Stream<const u8> t(b, 2); *s.at = 5; return s.Next() * 100 + t.Next() * 10 + t.Next() + s.left; }
struct Calls {
    u32 sum = 0;
    template <class F> struct Wrap;
    template <class... A> struct Wrap<u32 (Calls::*)(A...)> { static u32 Call(Calls& c, u32 (Calls::*f)(A...), u32 n) { u32 at = n; return (c.*f)(Give<A>(at)...); } };
    template <class A> static A Give(u32& at) { if constexpr (std::is_pointer_v<A>) return &at; else return at + 3; }
    u32 One(u32 a, u32 b) { return a * 10 + b; } u32 Two(u32* a, u32 b) { sum += b; return ++*a; }
    u32 Run(u32 n) { return Wrap<decltype(&Calls::One)>::Call(*this, &Calls::One, n) + Wrap<decltype(&Calls::Two)>::Call(*this, &Calls::Two, n) + sum; }
};
u32 calls(u32 n) { Calls c; return c.Run(n); }
struct Names { std::map<std::string, u32> all; Names(std::initializer_list<std::pair<const std::string, u32>> l) : all(l) {} };
struct Listed { std::vector<u32> v; Listed(std::initializer_list<u32> l) : v(l) {} };
static u32 total(std::initializer_list<u32> l) { u32 r = 0; for (u32 x : l) r = r * 3 + x; return r + u32(l.size()); }
u32 lists(u32 n) { Names a{{"x", n}, {"y", 5}}; Listed b{n, 4, 6}; u32 r = 0; for (auto& [k, v] : a.all) r = r * 7 + v; for (u32 x : {n, 3u, 8u}) r += x; return r + total({n, 2, 3}) + std::min({n, 7u, 9u}) * std::max({n, 11u, 3u}) + u32(b.v.size()); }
enum class Key : u16 { A = 1, B, C }; using Prop = std::variant<u8, u16, u32, u64, std::vector<u8>, std::vector<u32>>;
struct Props { std::map<Key, Prop> all{{static_cast<Key>(9), u8()}, {Key::A, u32()}, {Key::B, std::vector<u8>(4)}, {Key::C, std::vector<u32>(3)}}; };
u32 props(u32 n) { Props p; p.all[Key::A] = n * 3; u32 r = 0; for (auto& [k, v] : p.all) r = r * 5 + u32(k) + u32(v.index()); return r + std::get<u32>(p.all[Key::A]) + u32(std::get<std::vector<u32>>(p.all[Key::C]).size()); }
template <class... Ts> struct overload : Ts... { using Ts::operator()...; }; template <class... Ts> overload(Ts...) -> overload<Ts...>;
u32 visits(u32 n) {
    u32 sum = n; auto pod = [&]<typename T>(T& v) { v = T(v + 1); sum += u32(v) * u32(sizeof(T)); }; auto row = [&]<typename T>(std::vector<T>& v) { v.push_back(T(n)); sum += u32(v.size()); };
    Prop a = u8(n), b = std::vector<u32>(2);
    for (Prop* p : {&a, &b}) std::visit(overload{[&](u8& v) { pod(v); }, [&](u16& v) { pod(v); }, [&](u32& v) { pod(v); }, [&](u64& v) { pod(v); }, [&](std::vector<u8>& v) { row(v); }, [&](std::vector<u32>& v) { row(v); }}, *p);
    return sum;
}
struct Holder { std::shared_ptr<u32> p; Holder(std::nullptr_t) {} Holder(std::shared_ptr<u32> q) : p(q) {} };
template <class T, class U> T Or(bool yes, T v, U&& other) { return yes ? v : static_cast<T>(std::forward<U>(other)); }
static std::optional<u32> maybe(u32 n) { if (n % 3 == 0) return std::nullopt; return n; }
u32 nothing(u32 n) {
    Holder h = nullptr; if (n % 2) h = Holder(std::make_shared<u32>(n)); u32* q = &n; u32* old = std::exchange(q, nullptr); auto s = Or(n > 5, std::make_shared<u32>(3), nullptr);
    return (h.p ? *h.p : 77) + (maybe(n) == std::nullopt) * 100 + (maybe(n) != std::nullopt) * 200 + *old + (q == nullptr) + (s ? 1000 : 0);
}
u32 local(u32 n) {
    struct Area { u32 from, size; }; const Area areas[] = {{0, 10}, {10, 20}, {30, 5}}; std::vector<Area> more;
    auto it = std::find_if(std::begin(areas), std::end(areas), [&](const Area& a) { return n * 2 >= a.from && n * 2 < a.from + a.size; });
    auto& e = more.emplace_back(); e.from = n; more.push_back({3, 4}); using Ptr = std::shared_ptr<u32>; std::vector<Ptr> ptrs{std::make_shared<u32>(n), nullptr};
    return (it == std::end(areas) ? 99 : it->from + it->size) + more[0].from + u32(more.size()) + std::all_of(ptrs.begin(), ptrs.end(), [](const Ptr& p) { return p != nullptr; }) * 5;
}
u32 pointers(u32 n) { std::vector<u32*> v; std::vector<u32> of{n, 2, 3}; for (auto& x : of) v.push_back(&x); u32 r = 0; for (const auto& p : v) { *p += 1; r = r * 4 + *p; } for (auto& p : v) r += *p; return r; }
u32 tasks(u32 n) { auto t = std::make_shared<std::packaged_task<u32()>>([n] { return n * 6; }); auto f = t->get_future(); (*t)(); auto g = std::async(std::launch::async, [n] { return n + 2; }); return f.get() + g.get(); }
struct Code { union { u32 raw; u8 part[4]; }; }; struct Res { Code c; Code Get() const { return c; } }; static u32 see(const u32& x) { return x + 1; }
u32 parts(u32 n) { Res r; r.c.raw = n * 1000; return see(r.Get().raw); }
struct Btn { u32 k; void Set(u32& to, u32 v) { to += k * v; } }; static u32 less(u32 a, u32 b) { return a - b; }
u32 bound(u32 n) { u32 seen = 0; Btn b{n}; std::function<void(u32)> f = std::bind(&Btn::Set, &b, std::ref(seen), std::placeholders::_1); f(3u); f(4u); std::function<u32(u32, u32)> g = std::bind(less, std::placeholders::_2, std::placeholders::_1); return seen + g(n, n + 100); }
"#, &["makers", "streams", "calls", "lists", "props", "visits", "nothing", "local", "pointers", "tasks", "parts", "bound"]);
}

#[test]
fn captures_with_names_run_like_the_original() {
    runs_alike(r#"
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <vector>
typedef unsigned u32;
u32 made(u32 n) { std::function<u32()> t = [n] { return n * 3; }; auto run = [t{std::move(t)}, more = n + 4, &back = n](u32 x) { back += x; return t() + more * x; }; u32 r = run(2); return r * 100 + n; }
u32 kept(u32 n) { std::string s(n % 5 + 1, 'a'); auto p = std::make_shared<u32>(n); auto f = [s = std::move(s), q = p, k = 1u]() mutable { ++k; s += "b"; *q += k; return u32(s.size()) * 10 + k; }; u32 a = f(); u32 b = f(); return a * 1000 + b * 10 + *p; }
struct Box { u32 v = 5; u32 go(u32 n) { std::vector<u32> list{n, 2}; auto f = [this, list = std::move(list), n](u32 x) { return v + list[0] * x + list[1] + n; }; return f(3); } };
u32 boxed(u32 n) { Box b; return b.go(n); }
namespace detail { template <class T> struct maybe : std::false_type {}; template <class T> struct maybe<std::optional<T>> : std::true_type {}; }
template <class T> inline constexpr bool is_maybe = detail::maybe<T>::value;
template <class T> u32 ask(u32 n) { constexpr bool is = is_maybe<T>; if (is) return n + 1; return n * 2; }
u32 asked(u32 n) { return ask<u32>(n) * 100 + ask<std::optional<u32>>(n); }
"#, &["made", "kept", "boxed", "asked"]);
}

#[test]
fn names_of_libraries_run_like_the_original() {
    runs_alike(r#"
#include <algorithm>
#include <array>
#include <bitset>
#include <cstdint>
#include <cstring>
#include <ctime>
#include <format>
#include <functional>
#include <memory>
#include <map>
#include <string>
#include <type_traits>
#include <vector>
using u8 = std::uint8_t; using u16 = std::uint16_t; using u32 = std::uint32_t; using u64 = std::uint64_t;
enum class Kind : u8 { A = 3, B }; enum Plain { P0, P1 = 7 };
template <class T> requires std::is_enum_v<T> struct std::formatter<T, char> : std::formatter<std::underlying_type_t<T>, char> { template <class C> auto format(const T& v, C& c) const { return std::formatter<std::underlying_type_t<T>, char>::format(static_cast<std::underlying_type_t<T>>(v), c); } };
static u32 sum(const std::string& s) { u32 h = 7; for (char c : s) h = h * 31 + static_cast<unsigned char>(c); return h; }
u32 printed(u32 n) { Kind k = n % 2 ? Kind::A : Kind::B; Plain p = P1; std::string s = std::vformat("{} {:03} {}", std::make_format_args(k, p, n)); return sum(s) + sum(std::format("{:x}/{}", k, p)); }
namespace { struct Entry { u32 id; u16 flags; }; struct File { Entry all[5]; }; }
u32 found(u32 n) { File f{}; for (u32 i = 0; i < 5; ++i) f.all[i] = {i * 2, u16(i + 40)}; auto it = std::find_if(std::begin(f.all), std::end(f.all), [&](const Entry& e) { return e.id == n % 12; }); return it == std::end(f.all) ? 999 : it->flags + u32(it - std::begin(f.all)) * 1000 + u32(std::size(f.all)); }
struct Peer { enum : u8 { Off, On = 5, Gone } state = Off; u32 id = 0; };
u32 peers(u32 n) { Peer p[3]; Peer* c = &p[n % 3]; c->state = Peer::On; if (n % 2) c->state = Peer::Gone; u32 r = 0; for (auto& q : p) { r = r * 10 + q.state; if (q.state == Peer::On) r += 3; } switch (c->state) { case Peer::Gone: r += 100; break; default: r += 200; } return r; }
template <class T> struct Swapped { T v; Swapped() = default; Swapped(const T& x) : v(T(x << 8 | x >> 8)) {} Swapped& operator=(const T& x) { v = T(x << 8 | x >> 8); return *this; } template <class S> Swapped& operator=(const S& x) { return *this = T(x); } operator T() const { return T(v << 8 | v >> 8); } };
struct Mii { u32 a; Swapped<u16> crc; u16 Calc() const { return u16(a * 3 + 1); } void Fix() { crc = Calc(); crc = u32(crc) + 1u; } };
u32 crcs(u32 n) { Mii m{n, u16(4)}; m.Fix(); return m.crc.v * 2 + m.crc; }
u32 flags(u32 n) { std::bitset<32> b; b[n % 32] = true; b[3] = !b[3]; const auto& c = b; bool x = c[n % 32]; b[1] = b[3]; b[2].flip(); return u32(b.to_ulong()) * 3 + x + u32(b.count()); }
struct Code { u32 raw; }; struct Res { u32 n; Code Get() const { return {n + 1}; } }; static u32 see(const u32& x) { return x * 3; }
u32 temps(u32 n) { Res r{n}; std::map<std::string, std::vector<u8>> m; std::vector<u8> v{u8(n), 2}; m.emplace("text", v); m.emplace("text", std::vector<u8>{9}); return see(r.Get().raw) + u32(m.size()) * 100 + m["text"][0]; }
template <int P, int B, class T> struct Bits { u32 raw; operator T() const { return static_cast<T>((raw >> P) & ((1u << B) - 1)); } };
struct Pipe { struct { u32 base; enum Index : u32 { Byte = 0, Short = 1 }; union { u32 whole; Bits<4, 1, Index> kind; Bits<0, 3, u32> size; }; } part; };
u32 pipes(u32 n) { Pipe p{}; p.part.whole = n; const auto& q = p.part; bool two = q.kind != 0; auto k = q.kind == decltype(p.part)::Short ? 5u : 6u; return u32(two) * 100 + k * 10 + q.size; }
struct Hall { enum class State { In, Out }; struct Err { u32 n; }; template <class T> using Handle = std::shared_ptr<std::function<void(const T&)>>; std::vector<Handle<State>> all; std::vector<Handle<Err>> errs; Handle<State> Bind(std::function<void(const State&)> f); Handle<Err> Watch(std::function<void(const Err&)> f); template <class T> Handle<T> Keep(std::vector<Handle<T>>& in, std::function<void(const T&)> f); void Say(u32 n); };
template <class T> Hall::Handle<T> Hall::Keep(std::vector<Handle<T>>& in, std::function<void(const T&)> f) { in.push_back(std::make_shared<std::function<void(const T&)>>(f)); return in.back(); }
Hall::Handle<Hall::State> Hall::Bind(std::function<void(const State&)> f) { return Keep(all, f); }
Hall::Handle<Hall::Err> Hall::Watch(std::function<void(const Err&)> f) { return Keep(errs, f); }
void Hall::Say(u32 n) { for (auto& h : all) (*h)(n % 2 ? State::In : State::Out); for (auto& h : errs) (*h)(Err{n}); }
u32 halls(u32 n) { Hall h; u32 r = 1; auto a = h.Bind([&](const Hall::State& s) { r = r * 3 + u32(s); }); Hall::Handle<Hall::Err> b = h.Watch([&r](const Hall::Err& e) { r += e.n; }); h.Say(n); h.Say(n + 1); return r + u32(a.use_count()) * 1000 + u32(b == nullptr); }
u32 times(u32 n) { std::tm t{}; t.tm_year = 100 + n % 30; t.tm_mon = 3; t.tm_mday = 5; const std::tm* p = &t; std::time_t none{}; return p->tm_year * 100 + p->tm_mon * 10 + p->tm_mday + u32(none); }
u32 places(u32 n) { u32 v = n; void (*f)(u32) = nullptr; auto at = reinterpret_cast<std::uintptr_t>(&v); auto g = reinterpret_cast<std::uintptr_t>(f); return *reinterpret_cast<u32*>(at) + u32(g) + u32(reinterpret_cast<std::uintptr_t>(&see) != 0); }
"#, &["printed", "found", "peers", "crcs", "flags", "temps", "pipes", "halls", "times", "places"]);
}

#[test]
#[ignore = "needs Crypto++: a folder in CRYPTOPP with `include` and `cryptopp.lib`"]
fn ciphers_run_like_the_original() {
    runs_alike(r#"
#include <array>
#include <cstdint>
#include <vector>
#define CRYPTOPP_ENABLE_NAMESPACE_WEAK 1
#include <cryptopp/aes.h>
#include <cryptopp/cmac.h>
#include <cryptopp/hmac.h>
#include <cryptopp/md5.h>
#include <cryptopp/modes.h>
#include <cryptopp/osrng.h>
#include <cryptopp/sha.h>
using u8 = std::uint8_t; using u32 = std::uint32_t; using CryptoPP::AES;
static u32 sum(const u8* p, std::size_t n) { u32 h = 7; for (std::size_t i = 0; i < n; ++i) h = h * 31 + p[i]; return h; }
static std::vector<u8> data(u32 n) { std::vector<u8> v(n); for (u32 i = 0; i < n; ++i) v[i] = u8(i * 7 + n); return v; }
u32 digests(u32 n) {
    auto v = data(n * 5); std::array<u8, CryptoPP::SHA256::DIGESTSIZE> a; CryptoPP::SHA256().CalculateDigest(a.data(), v.data(), v.size());
    CryptoPP::SHA256 h; h.Update(v.data(), n); h.Update(v.data() + n, n * 4); std::array<u8, 32> b; h.Final(b.data()); h.Update(v.data(), n); std::array<u8, 32> c; h.Final(c.data());
    CryptoPP::SHA1 s; std::array<u8, CryptoPP::SHA1::DIGESTSIZE> d; s.CalculateDigest(d.data(), v.data(), v.size()); std::array<u8, CryptoPP::Weak::MD5::DIGESTSIZE> e; CryptoPP::Weak::MD5().CalculateDigest(e.data(), v.data(), v.size());
    return sum(a.data(), a.size()) ^ sum(b.data(), 32) * 3 ^ sum(c.data(), 32) ^ sum(d.data(), d.size()) ^ sum(e.data(), e.size()) ^ u32(h.DigestSize());
}
std::array<u8, AES::BLOCKSIZE> start(u32 n) { std::array<u8, AES::BLOCKSIZE> iv; for (u32 i = 0; i < 16; ++i) iv[i] = u8(255 - i * (n % 3)); return iv; }
u32 counters(u32 n) {
    auto key = data(16); auto iv = start(n); auto v = data(100); std::vector<u8> out(100), back(100);
    CryptoPP::CTR_Mode<AES>::Encryption e; e.SetKeyWithIV(key.data(), AES::BLOCKSIZE, iv.data()); e.ProcessData(out.data(), v.data(), n + 3); e.ProcessData(out.data() + n + 3, v.data() + n + 3, 97 - n);
    CryptoPP::CTR_Mode<AES>::Decryption d(key.data(), key.size(), iv.data()); d.Seek(n); d.ProcessData(back.data() + n, out.data() + n, 100 - n);
    bool same = true; for (u32 i = n; i < 100; ++i) same = same && back[i] == v[i]; d.Resynchronize(iv.data()); d.ProcessString(out.data(), 20); return sum(out.data(), 100) * 2 + same;
}
u32 chains(u32 n) {
    auto key = data(n % 2 ? 16 : 32); auto iv = start(n); auto v = data(96); std::vector<u8> out(96), back(96); CryptoPP::CBC_Mode<AES>::Encryption e(key.data(), key.size(), iv.data()); e.ProcessData(out.data(), v.data(), 32); e.ProcessData(out.data() + 32, v.data() + 32, 64);
    CryptoPP::CBC_Mode<CryptoPP::AES>::Decryption d; d.SetKeyWithIV(key.data(), key.size(), iv.data()); d.ProcessData(back.data(), out.data(), 96); return sum(out.data(), 96) * 2 + (back == v);
}
struct Pass { CryptoPP::HMAC<CryptoPP::SHA256> code; explicit Pass(const std::vector<u8>& key) : code(key.data(), key.size()) {} };
u32 codes(u32 n) {
    auto key = data(n * 3 + 1); auto v = data(n * 4); Pass p(key); std::array<u8, 32> a, b; p.code.CalculateDigest(a.data(), v.data(), v.size()); p.code.Update(v.data(), n); p.code.Update(v.data() + n, n * 3); p.code.Final(b.data());
    bool good = p.code.VerifyDigest(a.data(), v.data(), v.size()); a[3] ^= 1; bool bad = p.code.VerifyDigest(a.data(), v.data(), v.size());
    auto k = data(16); CryptoPP::CMAC<AES> m(k.data(), k.size()); std::array<u8, 16> c; m.Update(v.data(), v.size()); m.Final(c.data()); return (sum(a.data(), 32) ^ sum(b.data(), 32) * 5 ^ sum(c.data(), 16)) * 4 + good * 2 + bad;
}
u32 chances(u32 n) { CryptoPP::AutoSeededRandomPool r; std::array<u8, 64> a{}; r.GenerateBlock(a.data(), 64); u32 zeros = 0; for (u8 b : a) zeros += b == 0; u32 w = r.GenerateWord32(n, n + 4); return u32(zeros < 9) + u32(w >= n && w <= n + 4) * 2 + u32(r.GenerateByte() < 256); }
"#, &["digests", "counters", "chains", "codes", "chances"]);
}

#[test]
fn iterators_by_other_names_run_like_the_original() {
    runs_alike(r#"
#include <algorithm>
#include <array>
#include <cstdint>
#include <list>
#include <map>
#include <memory>
#include <optional>
#include <set>
#include <span>
#include <string>
#include <thread>
#include <unordered_map>
#include <utility>
#include <vector>
using u8 = std::uint8_t; using u16 = std::uint16_t; using u32 = std::uint32_t; using u64 = std::uint64_t;
template <class Key, class Value, std::size_t Size> class Lru {
public:
    using list_type = std::list<std::pair<Key, std::size_t>>; using array_type = std::array<Value, Size>;
    std::size_t size() const { return m_list.size(); }
    std::pair<bool, Value&> request(const Key& key) {
        auto i = find(key);
        if (i == m_list.cend()) { std::size_t next = size(); if (next >= Size) next = evict(); m_list.push_front(std::make_pair(key, next)); return std::pair<bool, Value&>(false, m_array[next]); }
        if (i != m_list.cbegin()) { auto backup = *i; m_list.erase(i); m_list.push_front(backup); return std::pair<bool, Value&>(true, m_array[backup.second]); }
        return std::pair<bool, Value&>(true, m_array[i->second]);
    }
private:
    typename list_type::const_iterator find(const Key& key) const { return std::find_if(m_list.cbegin(), m_list.cend(), [&key](const auto& el) { return el.first == key; }); }
    std::size_t evict() { typename list_type::iterator i = --m_list.end(); std::size_t at = i->second; m_list.erase(i); return at; }
    array_type m_array{}; list_type m_list;
};
u32 caches(u32 n) { Lru<u32, u32, 3> c; Lru<std::pair<u32, u32>, u16, 2> d; u32 r = 0; for (u32 i = 0; i < 12; ++i) { auto [hit, v] = c.request((i * n + i / 3) % 5); r = r * 3 + hit; if (!hit) v = i; r += v; d.request({i % 3, n % 2}).second = u16(i); } return r + u32(d.size()); }
class Package {
public:
    using DataType = std::map<std::string, std::string>;
    Package() = default; Package(std::initializer_list<DataType::value_type> list) : data(list) {}
    DataType::iterator begin() { return data.begin(); } DataType::const_iterator begin() const { return data.begin(); } DataType::iterator end() { return data.end(); } DataType::const_iterator end() const { return data.end(); }
    std::string Get(const std::string& k, const std::string& other) const { auto p = data.find(k); return p == data.end() ? other : p->second; }
    DataType data;
};
u32 packages(u32 n) { Package p{{"engine", "sdl"}, {"port", std::to_string(n)}}; u32 r = 0; for (const auto& [k, v] : p) r = r * 5 + u32(k.size() * v.size()); const Package& q = p; for (const auto& e : q) r += e.second[0]; for (auto& e : p) e.second += "x"; return r * 10 + u32(p.Get("port", "").size() + p.Get("none", "abcd").size()); }
constexpr std::array<char, 9> ID{"00000001"}; static const char PLAIN[5] = {"0123"};
struct User { std::array<char16_t, 10> name; u32 zero; }; static const User user{{u"AZAHAR"}, 3}; static constexpr std::array<u8, 3> all{1, 2, 3}; struct Item { u32 id; std::span<const u8> data; };
static const std::array<Item, 2> items{{{1, all}, {2, std::span<const u8>(all.data(), 2)}}};
u32 tables(u32 n) { std::optional<std::array<u8, 8>> arg; arg.emplace(); (*arg)[n % 8] = 5; arg = std::array<u8, 8>{}; std::unique_ptr<u8[]> room(new u8[n * 4 + 1]); room[n] = u8(n); u32 r = 0; for (const auto& i : items) r += i.id * u32(i.data.size()) + i.data[1]; return r * 100 + ID[7] + PLAIN[n % 4] + user.name[2] + user.zero + room[n] + (*arg)[n % 8]; }
static bool zeros(std::span<const u8> of) { return std::all_of(of.begin(), of.end(), [](u8 b) { return b == 0; }); }
template <std::size_t N> static bool zero(const std::array<u8, N>& of) { return std::all_of(of.begin(), of.end(), [](u8 b) { return b == 0; }); }
u32 keys(u32 n) { std::pair<std::array<u8, 4>, std::array<u8, 6>> k{}; k.second[n % 6] = u8(n % 3); return zero(k.first) * 4 + zero(k.second) * 2 + zeros(k.second); }
struct Seen { virtual ~Seen() = default; virtual void On(u32 n) = 0; }; struct Sum : Seen { u32 all = 0; void On(u32 n) override { all = all * 3 + n; } };
u32 watchers(u32 n) { std::list<Seen*> l; Sum a, b; l.push_back(&a); l.push_back(&b); for (auto& s : l) s->On(n); for (Seen* s : l) s->On(1); l.remove(&a); for (auto s : l) s->On(2); std::unordered_map<std::string, std::unique_ptr<Sum>> m; m["a"] = std::make_unique<Sum>(); m.at("a")->On(n); std::vector<const Sum*> v{&a, m["a"].get()}; u32 r = 0; for (const auto* s : v) r = r * 7 + s->all; return r + b.all; }
static void loop(u32* out, u32 by) { *out += by; } struct Runs { u32 all = 0; void Go(u32 n) { all += n; } };
u32 workers(u32 n) { u32 r = 1; std::thread t(loop, &r, n); t.join(); Runs x; std::thread u(&Runs::Go, &x, n + 1); u.join(); std::thread v{[&] { r += 5; }}; v.join(); return r * 100 + x.all; }
struct Broad { u16 node; bool on; }; struct Mac { std::array<u8, 6> a; bool operator==(const Mac&) const = default; };
struct MacHash { std::size_t operator()(const Mac& m) const { return m.a[0]; } };
u32 nodes(u32 n) { std::map<std::array<u8, 6>, Broad> m; for (u32 i = 0; i < 4; ++i) m[{u8(i * n), 1}] = {u16(i), i % 2 == 0}; auto can = [](const std::pair<std::array<u8, 6>, Broad>& p) { return p.second.on; }; auto it = std::find_if(m.begin(), m.end(), [&](const std::pair<std::array<u8, 6>, Broad>& p) { return can(p) && p.second.node > 0; }); return (it == m.end() ? 77 : it->second.node) + u32(std::count_if(m.begin(), m.end(), [](const auto& p) { return p.second.on; })) * 100; }
"#, &["caches", "packages", "tables", "keys", "watchers", "workers", "nodes"]);
}

/// What was left of a program of a thousand files.
#[test]
fn corners_of_a_larger_program_run_like_the_original() {
    runs_alike(r#"
#include <algorithm>
#include <array>
#include <atomic>
#include <bitset>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <functional>
#include <future>
#include <iterator>
#include <map>
#include <memory>
#include <string>
#include <thread>
#include <unordered_map>
#include <utility>
#include <vector>
using u8 = std::uint8_t; using u16 = std::uint16_t; using u32 = std::uint32_t; using u64 = std::uint64_t;
struct Item { u32 id; const u32& Get() const { return id; } };
struct Code { int raw; };
template <class T> struct Maybe { T value{}; Code code{0}; Maybe(Code c) : code(c) {} Maybe(T&& v) : value(std::move(v)) {} bool Failed() const { return code.raw != 0; } };
enum class Status { Fine, Bad };

unsigned zeroes(unsigned n) {
    auto is_all_zero = [](const auto& arr) { return std::all_of(arr.begin(), arr.end(), [](auto x) { return x == 0; }); };
    std::pair<std::array<u8, 4>, std::array<u8, 4>> keys{{u8(n & 1), 0, 0, 0}, {0, 0, u8(n & 2), 0}};
    std::vector<Item> all{{1}, {n}, {7}};
    const u32 wanted = n % 9;
    unsigned r = is_all_zero(keys.first) + is_all_zero(keys.second) * 2;
    if (std::ranges::any_of(all, [wanted](const auto& other) { return other.Get() == wanted; })) r += 100;
    std::ranges::for_each(all, [&r](auto item) { r += item.id * 3; });
    std::vector<u32> ids; std::ranges::transform(all, std::back_inserter(ids), [](const Item& item) { return item.id * 2; }); r += ids[1] + (unsigned)ids.size();
    auto can = [](auto& item) -> bool { return item.id > 5; };
    r += (unsigned)std::count_if(all.begin(), all.end(), [&can](const auto& item) { return can(item); });
    return r;
}

static std::pair<Maybe<std::shared_ptr<Item>>, std::chrono::nanoseconds> Open(u32 n) {
    if (n % 3 == 0) return std::make_pair(Code{4}, std::chrono::nanoseconds{0});
    const std::chrono::nanoseconds late{n * 10};
    auto file = std::make_shared<Item>(Item{n});
    return std::make_pair(std::move(file), late);
}
static std::pair<Status, std::shared_ptr<Item>> Find(u32 n) {
    if (n % 4 == 0) return std::make_pair(Status::Bad, nullptr);
    return std::make_pair(Status::Fine, std::make_shared<Item>(Item{n}));
}
unsigned pairs(unsigned n) {
    auto [file, late] = Open(n);
    auto [status, found] = Find(n);
    return (file.Failed() ? 1000u + file.code.raw : file.value->id) + (unsigned)late.count() + (status == Status::Bad ? 5 : found->id);
}

struct Turns { std::atomic<bool> on{true}; u32 left; u32 ran = 0; std::function<void(u32)> sleep; void Go() { while (sleep(3), on) { ran += 2; } } };
unsigned turns(unsigned n) {
    Turns t; t.left = n % 5; t.sleep = [&t](u32 by) { t.ran += by; if (t.left-- == 0) t.on = false; }; t.Go();
    constexpr u8 Size = 8;
    struct { u8 id = 3; u8 size = Size; } head;
    std::vector<u8> buffer(sizeof(head) + Size); std::memcpy(buffer.data(), &head, sizeof(head));
    return t.ran * 100 + buffer[1] + (unsigned)buffer.size();
}

struct Fix { u16 raw; Fix() : raw(0) {} Fix(u16 v) : raw(v) {} operator u16() const { return raw; } bool operator<(const Fix& o) const { return raw < o.raw; } };
static constexpr std::pair<u16, const char*> names[] = {{2, "two"}, {5, "five"}, {9, "nine"}, {30, "thirty"}};
unsigned smallest(unsigned n) {
    Fix all[3] = {Fix(u16(n * 7 % 13)), Fix(u16(n * 5 % 11)), Fix(u16(6))};
    u16 low = std::min({all[0], all[1], all[2]}), high = std::max({all[0], all[1], all[2]});
    const u16 index = u16(n);
    const auto it = std::lower_bound(std::begin(names), std::end(names) - 1, index, [](auto p, auto i) { return p.first < i; });
    unsigned r = low * 100 + high; if (it->first == index) r += (unsigned)std::strlen(it->second) * 10000;
    return r;
}

struct Swizzle { enum class Selector : u32 { x, y, z }; u32 bits; Selector First(int at) const { return Selector((bits >> at) % 3); } Selector Second(int at) const { return Selector((bits + at) % 3); } };
template <Swizzle::Selector (Swizzle::*getter)(int) const> std::string Letters(const Swizzle& s) {
    std::string out; for (int i = 0; i < 4; ++i) switch ((s.*getter)(i)) { case Swizzle::Selector::x: out += 'x'; break; case Swizzle::Selector::y: out += 'y'; break; default: out += 'z'; } return out;
}
constexpr auto LettersFirst = Letters<&Swizzle::First>;
constexpr auto LettersSecond = Letters<&Swizzle::Second>;
template <class T> struct Swapped { T raw{}; Swapped& operator=(const T& v) { raw = T(v << 8 | (v >> 8 & 255)); return *this; } bool operator==(const T& v) const { return T(raw << 8 | (raw >> 8 & 255)) == v; } };
struct Mii { u32 data = 0; Swapped<u16> crc; u16 Sum() { return u16(data * 31 + 7); } void Fix() { crc = Sum(); } bool Good() { return crc == Sum(); } };
static u8 Crc(const void* at, std::size_t n) { u8 r = 1; for (std::size_t i = 0; i < n; ++i) r = u8(r * 3 + static_cast<const u8*>(at)[i]); return r; }
unsigned letters(unsigned n) {
    Swizzle s{n * 7}; unsigned r = 0; for (char c : LettersFirst(s) + LettersSecond(s)) r = r * 3 + (c - 'x');
    Mii mii; mii.data = n; const bool before = mii.Good(); mii.Fix(); r += before * 10000 + mii.Good() * 20000;
    std::vector<u8> packet{u8(n), 4}; packet.push_back(Crc(packet.data(), packet.size())); return r * 256 + packet.back();
}

struct CoreTime { u32 raw; CoreTime(u32 v) : raw(v) {} CoreTime() : raw(1) {} static const CoreTime Usual; };
const CoreTime CoreTime::Usual{12345};
template <class T, int At> struct Bits { u32 raw; operator T() const { return T(raw >> At & 3); } };
struct Outputs { enum Semantic : u32 { X, Y, Z, W }; union { Bits<Semantic, 0> a; Bits<Semantic, 2> b; Bits<Semantic, 4> c; }; };
unsigned times(unsigned n) {
    const std::map<u32, CoreTime> all{{1, 30}, {2, CoreTime::Usual}, {3, 7}, {4, CoreTime()}};
    std::array<Item, 3> items; items.fill(Item()); std::array<std::shared_ptr<Item>, 2> held; held.fill(nullptr);
    unsigned r = all.at(n % 4 + 1).raw + items[n % 3].id + (held[n & 1] == nullptr);
    Outputs out; out.a.raw = n * 13; for (auto part : {out.a, out.a}) r += part;
    for (Outputs::Semantic semantic : {Outputs::Semantic(out.a), Outputs::Semantic(out.c)}) r = r * 5 + semantic;
    using Mine = Outputs; const Mine* mine = &out; for (auto semantic : {(Mine::Semantic)mine->a, (Mine::Semantic)mine->b}) r = r * 3 + semantic;
    return r;
}

struct Context : std::enable_shared_from_this<Context> {
    u32 slept = 0;
    template <class A, class R> void Run(A section, R result, bool really) {
        if (really) {
            auto task = std::make_shared<std::packaged_task<void()>>([this, section] { slept += section(*this); });
            auto future = task->get_future(); std::vector<std::function<void()>> queue; queue.push_back([task]() { (*task)(); }); queue[0](); future.wait(); result(*this);
        } else { slept = section(*this); result(*this); }
    }
    template <class T> u32 Push(const T& v) { u32 r = 0; std::memcpy(&r, &v, sizeof(T) < 4 ? sizeof(T) : 4); return r; }
    template <class T> T Pop() { T v; std::memset(&v, 3, sizeof(v)); return v; }
};
unsigned sections(unsigned n) {
    auto ctx = std::make_shared<Context>();
    ctx->Run([n](Context& c) { return c.slept + n; }, [](Context& c) { c.slept *= 2; }, n % 3 != 0);
    struct ProductCode { u8 code[4]; }; ProductCode code{}; std::memcpy(&code.code, &n, 4);
    std::array<u8, 6> seed{ctx->Pop<std::array<u8, 6>>()};
    std::unordered_map<std::string, std::vector<u8>> data; const std::vector<u8> value{u8(n), 2}; data.emplace("titleinfo", value); data.emplace("smdh", value);
    std::bitset<32> on, regs(n); on[n % 32] = true; u32 both = 0; for (std::size_t i = 0; i < 32; ++i) if (regs[i] && !on[i]) ++both;
    return ctx->slept * 1000 + ctx->Push(code) + seed[5] + (unsigned)data["smdh"].size() + data["titleinfo"][0] + both * 7;
}

template <class T> struct Session { virtual ~Session() = default; virtual u32 Make() = 0; T held; u32 Data() { return Make() + held; } };
struct Handler { virtual ~Handler() = default; virtual u32 Connected(std::shared_ptr<Item> s) { return s->id + kept; } u32 kept = 2; };
template <class Self> struct Framework : Handler { u32 more = 5; };
struct Folder final : Framework<Folder>, Session<u16> { Folder() { held = 9; } u32 Make() override { return 40; } };
unsigned folders(unsigned n) {
    auto folder = std::make_shared<Folder>(); auto [status, item] = Find(n | 1); unsigned r = folder->Connected(item) + folder->Data();
    const auto own = std::this_thread::get_id(); if (own == std::this_thread::get_id()) r += 1000; std::thread([&] { if (own != std::this_thread::get_id()) r += 5000; }).join();
    return r + (std::max(std::thread::hardware_concurrency(), 2U) >= 2);
}
"#, &["zeroes", "pairs", "turns", "smallest", "letters", "times", "sections", "folders"]);
}

#[test]
fn more_corners_of_a_larger_program_run_like_the_original() {
    runs_alike(r#"
#include <algorithm>
#include <array>
#include <atomic>
#include <bitset>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <ctime>
#include <functional>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <thread>
#include <vector>
#include <windows.h>
#undef min
#undef max
using u8 = std::uint8_t; using u16 = std::uint16_t; using u32 = std::uint32_t; using u64 = std::uint64_t;

unsigned handles(unsigned n) {
    void* handle = GetModuleHandleA("kernel32.dll"); const std::string name = n % 2 ? "GetTickCount" : "NoSuchThing";
    void* found = reinterpret_cast<void*>(GetProcAddress(static_cast<HMODULE>(handle), name.c_str()));
    return (handle != nullptr) + (found != nullptr) * 2;
}

struct Socket { std::atomic<u32> sum{0}; };
static void SocketLoop(Socket* socket) { socket->sum += 5; }
unsigned threads(unsigned n) {
    Socket socket; std::thread worker{SocketLoop, &socket}; worker.join(); std::unique_ptr<Socket> held = std::make_unique<Socket>();
    std::thread other; other = std::thread{SocketLoop, held.get()}; other.join();
    const u64 time = std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count();
    return socket.sum + held->sum * 10 + (time > 1000000) * 100 + n;
}

namespace Pica {
struct FramebufferConfig { u32 other; };
struct FramebufferRegs { struct FramebufferConfig { u32 w; u32 GetWidth() const { return w * 8; } enum Format : u32 { A, B, C }; Format format; }; FramebufferConfig framebuffer; };
struct Internal { union { struct { u32 first; FramebufferRegs framebuffer; }; std::array<u32, 8> all; }; };
struct Regs { Internal internal; FramebufferConfig config; struct Out { enum Semantic : u32 { X, Y, Z, INVALID = 31 }; Semantic map_x, map_y; }; Out outs[2]; };
}
unsigned frames(unsigned n) {
    Pica::Regs regs{}; regs.internal.framebuffer.framebuffer.w = n; regs.internal.framebuffer.framebuffer.format = Pica::FramebufferRegs::FramebufferConfig::Format(n % 3);
    const auto& framebuffer = regs.internal.framebuffer.framebuffer; unsigned r = framebuffer.GetWidth() + (framebuffer.format == Pica::FramebufferRegs::FramebufferConfig::B) * 1000;
    using Out = Pica::Regs::Out; const Out* outs = regs.outs; regs.outs[1].map_y = Out::Semantic(n % 4);
    const std::map<Out::Semantic, std::pair<int, u32>> map{{Out::X, {1, 2}}, {Out::Y, {3, 4}}, {Out::Z, {5, 6}}};
    for (int i = 0; i < 2; ++i) for (const auto& semantic : std::vector<Out::Semantic>{outs[i].map_x, outs[i].map_y}) { if (semantic == Out::INVALID || !map.count(semantic)) continue; r = r * 3 + map.at(semantic).second; }
    return r;
}

struct Body { std::array<char, 8> issuer; std::array<u8, 4> hash; };
template <class T> struct Files { std::map<std::string, std::vector<u8>> items; void Add(const std::string& name, const T& data) { items.insert({name, std::vector<u8>(data.begin(), data.end())}); } void Add(const std::string& name, std::string_view more) { items[name] = {more.begin(), more.end()}; } };
unsigned texts(unsigned n) {
    Body body{}; std::memcpy(body.issuer.data(), "abcdefg", n % 8); body.hash = {1, 2, 3, u8(n)};
    const auto end = std::find(body.issuer.begin(), body.issuer.end(), char{0}); const std::string issuer(body.issuer.begin(), end);
    std::vector<u8> out{9}; out.insert(out.begin(), body.hash.begin(), body.hash.end()); out.insert(out.end(), body.hash.begin(), body.hash.begin() + 2);
    std::vector<u32> words(3); std::copy_n(body.hash.begin(), 3, std::begin(words)); u32 table[4]; std::copy_n(words.data(), 3, std::begin(table));
    Files<std::string> files; files.Add("a", issuer); files.Add("b", std::string_view("xyz"));
    unsigned r = (unsigned)issuer.size(); for (u8 b : out) r = r * 7 + b; return r + table[2] * 100 + (unsigned)files.items["a"].size() * 1000 + files.items["b"][1];
}

struct Settings { std::optional<std::tm> when; std::string text; };
struct Reg { int index; bool wide; constexpr Reg(int i, bool w) : index(i), wide(w) {} };
constexpr Reg ToReg(std::size_t i) { return i < 4 ? Reg(int(i), false) : Reg(int(i) - 4, true); }
static std::bitset<32> Build(std::initializer_list<Reg> all) { std::bitset<32> bits; for (const Reg& reg : all) bits[reg.index + reg.wide * 4] = true; return bits; }
const std::bitset<32> Saved = Build({ToReg(1), ToReg(5)});
unsigned regs(unsigned n) {
    unsigned r = 0; for (std::size_t i = 0; i < Saved.size(); ++i) if (Saved[i]) { const Reg reg = ToReg(i); r = r * 10 + reg.index + reg.wide * 5; }
    std::bitset<32> pending(n); for (std::size_t i = 0; i < 6; ++i) if (pending[i]) { pending[i] = false; ++r; }
    std::tm date{}; date.tm_year = 100 + n; date.tm_mday = 1; date.tm_isdst = -1; std::tm later = date; later.tm_mon = 2; Settings s; s.when = later;
    return r + (unsigned)pending.count() * 100 + s.when->tm_year + s.when->tm_mon;
}

struct Entry { char* dir; };
unsigned folders(unsigned n) {
    char letters[8] = "/home/x"; letters[n % 7 + 1] = 0; Entry entry{letters}; const Entry* pw = &entry; std::string home;
    if (home.empty()) { home = pw->dir; }
    const bool a = n & 1, b = n & 2; const std::string bits = a ? "32" : (b ? "24" : "16"); return home.size() * 100 + bits[0] * 3 + bits[1];
}

struct Titles {
    std::vector<std::pair<std::string, u32>> all; u32 asked = 0; u32 table[4] = {1, 2, 3, 4};
    std::size_t Find(u32 id) { ++asked; for (std::size_t i = 0; i < all.size(); ++i) if (all[i].second == id) return i; return 0; }
    u32 Mix(u32 id) { std::string name = all[Find(id)].first; all[Find(id)].second += 5; return u32(name.size()) + table[Find(id) + 1] * 10; }
};
unsigned titles(unsigned n) { Titles t; t.all = {{"a", 1}, {"bcd", 2}, {"ef", n}}; return t.Mix(n % 4) + t.asked * 100 + t.all[1].second * 1000; }

using Frame = std::array<std::int16_t, 2>;
template <typename Function> static void Over(const std::vector<Frame>& input, Frame& output, Function fn) { for (std::size_t i = 0; i + 1 < input.size(); ++i) { const Frame made = fn(u64(i), input[i], input[i + 1]); output[0] += made[0]; output[1] += made[1]; } }
unsigned mixes(unsigned n) {
    std::vector<Frame> input{{1, 2}, {3, std::int16_t(n)}, {5, 6}}; Frame a{}, b{};
    Over(input, a, [](u64 at, const auto& x0, const auto& x1) { return x0; });
    Over(input, b, [](u64 at, const auto& x0, const auto& x1) { return Frame{std::int16_t(x0[0] * at + x1[1]), std::int16_t(x1[0] - x0[1])}; });
    return u32(a[0] + a[1] * 10) + u32(b[0]) * 100 + u32(u16(b[1])) * 7;
}

struct Calls { std::function<void(int)> first; std::function<void(int)> second; };
static void Later(const std::function<void()>& run) { run(); run(); }
unsigned nested(unsigned n) {
    unsigned seen = 0; const std::function<void(unsigned)> status = [&seen](unsigned s) { seen = seen * 3 + s; };
    Later([=] { int least = 100; Calls calls{[](int) {}, [&](int v) { least = std::min(least, v); status(unsigned(least)); }}; calls.first(1); calls.second(int(n)); calls.second(4); });
    return seen;
}

template <class T> struct Result { bool has; T value; Result(const T& v) : has(true), value(v) {} Result(T&& v) : has(true), value(std::move(v)) {} };
static std::pair<Result<std::shared_ptr<int>>, u32> Opened(unsigned n) { auto file = std::make_shared<int>(int(n)); return std::make_pair(std::move(file), 7u); }
static std::pair<Result<std::shared_ptr<int>>, u32> Copied(unsigned n, std::shared_ptr<int>& kept) { return std::make_pair(kept, n); }
unsigned opened(unsigned n) { auto kept = std::make_shared<int>(3); const auto [a, b] = Opened(n); const auto [c, d] = Copied(n, kept); return *a.value + b + *c.value * 100 + d * 1000 + unsigned(kept.use_count()) * 7; }
"#, &["handles", "threads", "frames", "texts", "regs", "folders", "titles", "mixes", "nested", "opened"]);
}
