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

/// How little an item knows of what it should do.
fn unsure(item: &str) -> i32 {
    match item {
        i if i.contains("unimplemented!(\"{}\", \"not translated yet: ") => 3,
        i if i.contains(crate::draft_cpp::class::UNSEEN) => 2,
        // An older draft fills in the fields where the class has a constructor for that.
        i if i.contains("fn default() -> Self") && !i.contains("Self::new") => 1,
        _ => 0,
    }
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
                let said = if said.starts_with("pub ") { said.split([':', '(', '=', ';', '{']).next().unwrap_or(said).trim() } else if said.starts_with("impl Clone for ") { said.split(" {").next().unwrap_or(said) } else { said };
                let text = whole.join("\n");
                if self.seen.insert((String::new(), said.to_owned())) {
                    self.items.push((text, Vec::new()));
                } else if said.starts_with("impl Clone for ") && let Some(old) = self.items.iter_mut().find(|i| i.0.starts_with(&format!("{said} {{"))) && unsure(&old.0) > unsure(&text) {
                    old.0 = text;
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
                if !self.seen.insert((head.clone(), name.to_owned())) {
                    let text = one.join("\n");
                    let old = self.items.iter_mut().find(|i| i.0 == head).and_then(|i| i.1.iter_mut().find(|i| i.contains(&format!("{name}("))));
                    if let Some(old) = old && unsure(old) > unsure(&text) {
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

    /// What says itself how it is copied or made does not also get Rust's own way, which another draft may have.
    fn settle(&mut self) {
        let says = |of: &str| -> BTreeSet<String> { self.items.iter().filter_map(|i| Some(i.0.strip_prefix(of)?.split(" {").next()?.to_owned())).collect() };
        let (own, made) = (says("impl Clone for "), says("impl Default for "));
        for (item, _) in &mut self.items {
            let name = item.lines().find_map(|l| l.strip_prefix("pub struct ")).map(|l| l.trim_end_matches(['{', ' ', ';']).to_owned());
            if name.as_ref().is_some_and(|n| made.contains(n)) {
                *item = item.replacen("#[derive(Clone, Default)]", "#[derive(Clone)]", 1).replacen("#[derive(Default)]\n", "", 1);
            }
            if name.is_some_and(|n| own.contains(&n)) {
                *item = item.replacen("#[derive(Clone, Default)]", "#[derive(Default)]", 1).replacen("#[derive(Clone)]\n", "", 1);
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
        // What a C++ file only names itself comes after what it has. It is there already when nothing drafted the file again.
        let at = out.join(format!("{module}.rs"));
        if !module.ends_with("_t") && modules.contains(&module) && let Ok(mut text) = crate::common::any_text(&at) {
            for ((inside, name), mut parts) in made {
                parts.settle();
                let lines: Vec<&str> = parts.lines().collect();
                if inside.is_empty() && !text.contains(&format!("\npub struct {name};")) {
                    text.push_str(&format!("\n{}\n", lines.join("\n")));
                }
            }
            write_text(&at, &text)?;
            continue;
        }
        let mut space = Space::default();
        for ((inside, _), mut parts) in made {
            let pad = "    ".repeat(inside.len());
            parts.settle();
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
/// The call stays beside it as a comment: the file that has the method may only be missing in this round.
fn undefined(text: &str, known: &BTreeSet<(String, String)>) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let (mut from, mut changed) = (0, false);
    while let Some(i) = text[from..].find("{ unsafe fn call(at: *mut ").map(|i| i + from) {
        let Some(end) = text[i..].find(" } } call }").map(|e| e + i) else { break };
        let open = "{ unsafe { ";
        let Some(body) = text[i..end].rfind(open).map(|b| b + i + open.len()) else { break };
        let was = &text[body..end];
        let does = was.split_once(" /* ").filter(|w| w.0.ends_with(": no file defines it\")")).and_then(|w| w.1.strip_suffix(" */")).unwrap_or(was);
        // `(*(at as *mut Class)).method(__a0)`
        let gone = does.starts_with("(*(").then(|| does.split_once(")).")).flatten().and_then(|(object, call)| {
            let class = object.rsplit_once(" as *mut ")?.1;
            let method = call.split('(').next()?;
            let class = class.rsplit("::").next()?;
            (class.chars().all(|c| c.is_alphanumeric() || c == '_') && !known.contains(&(class.to_owned(), method.to_owned()))).then(|| format!("{class}::{method}"))
        });
        out.push_str(&text[from..body]);
        let now = gone.map_or_else(|| does.to_owned(), |name| format!("unimplemented!(\"{name}: no file defines it\") /* {does} */"));
        changed |= now != was;
        out.push_str(&now);
        from = end;
    }
    out.push_str(&text[from..]);
    changed |= unmade(&mut out, known);
    changed.then_some(out)
}

/// The same for `fn default()` of a class whose constructor no file has.
fn unmade(text: &mut String, known: &BTreeSet<(String, String)>) -> bool {
    let (mut class, mut within, mut changed) = (String::new(), false, false);
    let lines: Vec<String> = text.split('\n').map(|line| {
        let said = line.trim_start();
        if let Some(of) = said.strip_prefix("impl Default for ").and_then(|l| l.strip_suffix(" {")) {
            class = of.to_owned();
        }
        if !std::mem::replace(&mut within, said == "fn default() -> Self {") || class.is_empty() {
            return line.to_owned();
        }
        let does = said.split_once(" /* ").filter(|w| w.0.ends_with(": no file defines it\")")).and_then(|w| w.1.strip_suffix(" */")).unwrap_or(said);
        let Some(new) = does.strip_prefix("unsafe { ").unwrap_or(does).strip_prefix("Self::").and_then(|c| c.split('(').next()) else { return line.to_owned() };
        let now = if known.contains(&(class.clone(), new.to_owned())) { does.to_owned() } else { format!("unimplemented!(\"{class}::{new}: no file defines it\") /* {does} */") };
        changed |= now != said;
        format!("{}{now}", &line[..line.len() - said.len()])
    }).collect();
    if changed {
        *text = lines.join("\n");
    }
    changed
}

#[test]
fn tables_stop_where_no_file_has_the_method() {
    let text = "impl A {\n    pub fn Run(&mut self) {}\n}\nRun: { unsafe fn call(at: *mut A) { unsafe { (*(at as *mut A)).Run() } } call }, Get: { unsafe fn call(at: *mut A, __a0: bool) -> u32 { unsafe { (*(at as *mut A)).Get(__a0) } } call }, }";
    let known = methods(text).into_iter().collect();
    let new = undefined(text, &known).unwrap();
    assert!(new.contains("(*(at as *mut A)).Run() } } call }") && new.contains("-> u32 { unsafe { unimplemented!(\"A::Get: no file defines it\") /* (*(at as *mut A)).Get(__a0) */ } } call }"), "{new}");
    assert!(undefined(&new, &known).is_none());
    let made = "impl Default for A {\n    fn default() -> Self {\n        Self::new()\n    }\n}\n";
    let gone = undefined(made, &known).unwrap();
    assert!(gone.contains("        unimplemented!(\"A::new: no file defines it\") /* Self::new() */"), "{gone}");
    assert_eq!(undefined(&gone, &BTreeSet::from([("A".to_owned(), "new".to_owned())])).as_deref(), Some(made));
    // The file with the method is back.
    let both = methods(&text.replace("Run(&mut self) {}\n", "Run(&mut self) {}\n    pub fn Get(&mut self) {}\n")).into_iter().collect();
    assert_eq!(undefined(&new, &both).as_deref(), Some(text));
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

#[cfg(test)]
#[path = "gather_tests.rs"]
mod tests;
