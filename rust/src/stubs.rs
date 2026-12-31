//! Writes the Rust side of a comparison: the test, the empty port with all that its writer needs to know, and the types, variables and calls that the ports share.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::{Captures, Regex};

use crate::common::{Res, any_text, file_name, write_plain};
use crate::compare::{ENOUGH, Plan, Sig, unsized_};
use crate::source::re;
use crate::types::{Shape, T, Types, ident};
use crate::wording::{is_name, ready_calls};

pub const TO_32: &str = include_str!("../texts/to_32.rs");
pub const IS_IT: &str = include_str!("../texts/is_it.rs");
pub const THEIRS: &str = include_str!("../texts/theirs.rs");
const ARM_DIV: &str = include_str!("../texts/arm_div.rs");
const C_AT: &str = include_str!("../texts/c_at.rs");
const TEST: &str = include_str!("../texts/test.rs");
const STUB_HEAD: &str = include_str!("../texts/stub_head.rs");
/// How each shared file begins.
pub const HEADS: [(&str, &str); 3] = [("c_types.rs", include_str!("../texts/c_types.rs")), ("c_globals.rs", include_str!("../texts/c_globals.rs")), ("c_calls.rs", include_str!("../texts/c_calls.rs"))];

type Items = IndexMap<String, String>;
/// Where a function has its port: the module, and its name there.
pub type Ported = IndexMap<String, (String, String)>;

impl Plan<'_> {
    fn alias(&self, f: &str) -> String {
        ident(self.alias.get(f).map_or(f, |x| x))
    }

    fn renamed(&self, g: &str) -> String {
        self.rename.get(g).cloned().unwrap_or_else(|| g.into())
    }

    /// The Rust names of a function: one for each kind of call when it takes any number of arguments.
    fn called(&self, f: &str) -> Vec<String> {
        self.variants.get(f).map_or_else(|| vec![self.alias(f)], |all| all.keys().cloned().collect())
    }
}

fn returns(t: &T) -> String {
    if *t == T::Void { String::new() } else { format!(" -> {}", Types::rust(t, "")) }
}

/// `calls`: the text of c_calls.rs.
pub fn rust_test(plan: &Plan, krate: &str, module: &str, dll: &str, calls: &str) -> String {
    let types = &plan.types;
    let mut checks = vec![];
    for (i, k) in types.order.iter().enumerate() {
        let name = Types::name(k);
        checks.push(format!("        assert_eq!(std::mem::size_of::<c_types::{name}>() as c_int, size({i}), \"size of {name}\");"));
        if let Shape::Fields(fields) = &types.c[k] {
            for (j, (f, ..)) in fields.iter().enumerate().filter(|x| x.1.2.is_none_or(|b| b == 0)) {
                checks.push(format!("        assert_eq!(std::mem::offset_of!(c_types::{name}, {}) as c_int, offset({i}, {j}), \"position of {name}.{f}\");", ident(f)));
            }
        }
    }
    let mut sizes = String::new();
    if !checks.is_empty() {
        sizes = format!("#[test]\nfn types_match_the_original() {{\n    let size: unsafe extern \"C\" fn(c_int) -> c_int = unsafe {{ std::mem::transmute(original(c\"rom2rust_size\")) }};\n    let offset: unsafe extern \"C\" fn(c_int, c_int) -> c_int = unsafe {{ std::mem::transmute(original(c\"rom2rust_offset\")) }};\n    unsafe {{\n{}\n    }}\n}}\n", checks.join("\n"));
    }
    let mut tests = String::new();
    for (i, cases, name, sig) in &plan.auto {
        let kind = Types::rust(&sig.back, "c_types::");
        let fields: Vec<String> = sig.takes.iter().map(|(p, t, _)| format!("{}: {},", ident(p), Types::rust(t, "c_types::"))).collect();
        let nothing = sig.back == T::Void;
        let keep = if nothing { String::new() } else { format!("(ret as *mut {kind}).write_unaligned(v);") };
        let more = if sig.takes.iter().any(|x| x.0 == "rom2rust_more") { " let more = *(a.rom2rust_more as *const [u64; 8]);" } else { "" }; // on the stack, where C keeps them
        let given: Vec<String> = sig.takes.iter().map(|(p, ..)| if *p == "rom2rust_more" { "more.as_ptr() as *mut i8".into() } else { format!("a.{}", ident(p)) }).collect();
        tests += &format!("#[test]
fn {0}() {{
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Args {{ {1} }}
    unsafe extern \"C\" fn call(args: *mut c_void, ret: *mut c_void) -> c_int {{
        let done = catch_unwind(AssertUnwindSafe(|| unsafe {{
            let a = *(args as *const Args);{more}
            let v{2} = code::{0}({3});
            {keep}
        }}));
        done.is_err() as c_int
    }}
    compare({i}, {cases}, call);
}}
", ident(name), fields.join(" "), if nothing { String::new() } else { format!(": {kind}") }, given.join(", "));
    }
    let mut binds = vec![];
    for (i, g) in plan.globals.keys().enumerate().filter(|x| plan.own.contains(x.1)) {
        binds.push(format!("        c_globals::{}.bind(global({i}).cast());", ident(&plan.renamed(g))));
    }
    for (i, f) in plan.fakes.keys().enumerate().filter(|x| plan.own.contains(x.1)) {
        for x in plan.called(f) {
            binds.push(format!("        c_calls::connect(\"{x}\", fake({i}));"));
            binds.push(format!("        pair(c_calls::{x} as *const () as usize, fake({i}));"));
        }
    }
    let led = led_to(calls, module);
    for (i, f) in plan.named.iter().enumerate() {
        if plan.elsewhere.contains_key(f) {
            let x = plan.alias(f);
            binds.push(format!("        c_calls::connect(\"{x}\", named({i}));"));
            binds.push(format!("        pair(c_calls::{x} as *const () as usize, named({i}));"));
        } else if plan.all.contains(f) {
            let x = ident(f);
            binds.push(format!("        c_calls::connect(\"={x}\", named({i}));")); // with `=` it is only for is_it: calls go to the port
            binds.push(format!("        pair(code::{x} as *const () as usize, named({i}));"));
            if let Some(name) = led.get(x.as_str()) { // other files call it here, and tables.rs uses this too
                binds.push(format!("        pair(c_calls::{name} as *const () as usize, named({i}));"));
            }
        }
    }
    fill(TEST, &[("binds", &binds.join("\n")), ("enough", &ENOUGH.to_string()), ("crate", krate), ("module", module), ("dll", dll), ("sizes", &sizes), ("tests", &tests)])
}

/// Puts these texts in the place of @name@.
fn fill(text: &str, all: &[(&str, &str)]) -> String {
    re!(NAME, r"@(\w+)@");
    NAME.replace_all(text, |m: &Captures| all.iter().find(|x| x.0 == &m[1]).map_or(m[0].to_owned(), |x| x.1.to_owned())).into_owned()
}

/// The functions of c_calls.rs that lead to a port in this module: {the port: the first function that calls it}.
fn led_to<'c>(calls: &'c str, module: &str) -> HashMap<&'c str, &'c str> {
    re!(HEAD, r#"\Apub unsafe extern "C-unwind" fn ((?:r#)?\w+)\([^{]*\{\z"#);
    let (start, mut inside, mut out) = (format!("    crate::{module}::"), None, HashMap::new());
    for line in calls.lines() {
        if let Some(m) = HEAD.captures(line) {
            inside = Some(m.get(1).unwrap().as_str());
        } else if line.starts_with('}') {
            inside = None;
        } else if let (Some(f), Some((port, _))) = (inside, line.strip_prefix(&start).and_then(|x| x.split_once('('))) {
            out.entry(port).or_insert(f);
        }
    }
    out
}

/// One line about a global: its Rust type, and what is different from the C.
fn place(name: &str, item: &str) -> Option<String> {
    re!(KIND, r": Global<(.*)> =");
    re!(ABOUT, r"\A/// C: (.*)");
    re!(WAS, r", (\w+) of \S+\z");
    re!(SIZE, r"\[(\d*)\]");
    let kind = KIND.captures(item)?[1].to_owned();
    let c = ABOUT.captures(item).map(|m| m[1].to_owned()).unwrap_or_default();
    let mut notes = vec![];
    if let Some(was) = WAS.captures(&c) {
        notes.push(format!("{} in the C", &was[1]));
    }
    let sizes: Vec<String> = SIZE.captures_iter(&c).map(|m| m[1].to_owned()).collect();
    if sizes.len() > 1 && sizes[1..].iter().all(|x| !x.is_empty()) && kind.starts_with('[') {
        let at: Vec<char> = "abcdefgh".chars().take(sizes.len()).collect();
        let mut steps: Vec<String> = (0..sizes.len() - 1).zip(&at).map(|(i, x)| format!("{x} * {}", sizes[i + 1..].iter().map(|x| x.parse::<u128>().unwrap_or(0)).product::<u128>())).collect();
        steps.push(at[at.len() - 1].to_string());
        notes.push(format!("one flat array here: item {} of the C is number {}", at.iter().map(|x| format!("[{x}]")).collect::<String>(), steps.join(" + ")));
    }
    Some(format!("//   {name}.get(): *mut {kind}{}", if notes.is_empty() { String::new() } else { format!("   // {}", notes.join("; ")) }))
}

pub fn rust_stubs(plan: &Plan, manual: &IndexMap<&str, String>, file: &str) -> String {
    re!(FN, r"\bfn (.*) \{");
    let items = shared_items(plan);
    let (given, calls, types) = (&items["c_globals.rs"], &items["c_calls.rs"], &items["c_types.rs"]);
    let mut out = vec![STUB_HEAD.replace("FILE", file)];
    let lines = |names: &[String]| names.iter().filter_map(|n| place(n, given.get(n).map_or("", |x| x))).collect::<Vec<_>>();
    let own: Vec<String> = plan.globals.keys().filter(|g| !plan.src.tables.contains(*g) && plan.own.contains(*g)).map(|g| plan.renamed(g)).collect();
    if !own.is_empty() {
        out.push(format!("// Globals of the original: use gName.get(), a pointer to the value. Here: {}", own.join(", ")));
        out.extend(lines(&own));
        out.push(String::new());
    }
    for (g, at, _, name) in plan.src.fixed.iter().filter(|x| plan.own.contains(x.0)) {
        out.push(format!("// The console's memory at {at:#x} ({name}) is {g} in c_globals.rs, as 16-bit items. Never use the address itself: it does not exist on Android.\n"));
    }
    if !plan.places.is_empty() {
        let last = out.last_mut().unwrap();
        last.truncate(last.trim_end_matches('\n').len());
        out.extend(plan.places.iter().map(|x| format!("//   {x}")));
        out.push(String::new());
    }
    for (g, (f, v, _)) in plan.globals.keys().filter(|g| plan.own.contains(*g)).filter_map(|g| Some((g, plan.src.kept.get(g)?))) {
        out.push(format!("// The static variable {v} inside {f} is {g} in c_globals.rs. Keep it there, not in a Rust static.\n"));
    }
    let tables: Vec<String> = plan.src.tables.iter().filter(|g| plan.own.contains(*g)).map(|g| plan.renamed(g)).collect::<BTreeSet<_>>().into_iter().collect();
    if !tables.is_empty() {
        out.push(format!("// Constant tables of the original. Use sName.get(), never make your own copy: {}", tables.join(", ")));
        out.extend(lines(&tables));
        out.push(String::new());
    }
    let known: HashSet<String> = { re!(CONST, r"\bpub const (\w+):"); types.values().flat_map(|x| CONST.captures_iter(x)).map(|m| m[1].to_owned()).collect() };
    let rows: Vec<String> = plan.constants.iter().filter(|x| !known.contains(&x.0)).map(|(w, t, v)| if is_name(w) { format!("const {w}: {t} = {v};") } else { format!("// {w} is {v}") }).collect();
    if !rows.is_empty() {
        out.push("// Constants of the original, worked out by the compiler. Do not change them.".into());
        out.extend(rows);
        out.push(String::new());
    }
    if !plan.narrow.is_empty() {
        out.push(format!("// 32-BIT POINTERS: line {} of the original keeps a pointer in 32 bits. Android's pointers have 64.\n// Use to_32(pointer), which gives a u32, and from_32::<Item>(value as usize), which gives the pointer back. They remember the full address.\n// A pointer made from an i32 repeats the sign bit: write from_32::<Item>((value as i32) as usize), not (value as u32) as usize.\n",
            plan.narrow.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", ")));
    }
    let others: Vec<String> = plan.fakes.keys().filter(|f| plan.own.contains(*f)).chain(plan.elsewhere.keys()).flat_map(|f| plan.called(f)).collect();
    if !others.is_empty() {
        out.push(format!("// Functions from other files or cards: call them by name, they are in c_calls.rs. Do not port them here: {}", others.join(", ")));
        out.extend(others.iter().filter_map(|x| Some(format!("//   {}", &FN.captures(calls.get(x.strip_prefix("r#").unwrap_or(x))?)?[1]))));
        out.push("// They are ready to call, also when their own card is not done. In the test they give the same answers as in the original.\n".into());
    }
    if !plan.written.is_empty() {
        out.push("// What these macro calls of the original mean, written out by the compiler. Use exactly these numbers:".into());
        out.extend(plan.written.iter().map(|(k, v)| format!("//   {k} => {}", ready_calls(v, &plan.variants))));
        out.push(String::new());
    }
    if !plan.macros.is_empty() {
        out.push("// Macros of the original that are used here:".into());
        out.extend(plan.macros.iter().map(|x| format!("//   {x}")));
        out.push(String::new());
    }
    if !plan.words.is_empty() {
        out.push(format!("// Text the original passes on, exactly. Use it as c\"...\".as_ptr().cast(), because Android has another type for text than this PC: {}\n// Where the original passes __builtin_return_address(0), pass std::ptr::null().\n", plan.words[..plan.words.len().min(20)].join(", ")));
    }
    let original = |name: &str| match plan.code.get(name) {
        Some((line, text)) if !text.is_empty() => format!("// The original, line {line}:\n{}", text.split('\n').map(|x| format!("{}\n", format!("//   {x}").trim_end())).collect::<String>()),
        _ => String::new(),
    };
    let empty = |name: &str, sig: &Sig| format!("{}pub unsafe extern \"C-unwind\" fn {}({}){} {{\n    todo!(\"port {name}\")\n}}\n", original(name), ident(name), sig.takes.iter().map(|(p, t, _)| format!("{}: {}", ident(p), Types::rust(t, ""))).collect::<Vec<_>>().join(", "), returns(&sig.back));
    out.extend(plan.auto.iter().map(|(_, _, name, sig)| empty(name, sig)));
    for (name, sig) in &plan.heads {
        let why = manual.get(name).map_or("Compared through the functions that call it.".to_owned(), |why| format!("NOT COMPARED with the original: {why}. Port every line and test it yourself."));
        out.push(format!("// {why}\n{}", empty(name, sig)));
    }
    out.join("\n")
}

/// What goes into the files that all ports share, by file and by name.
pub fn shared_items(plan: &Plan) -> IndexMap<&'static str, Items> {
    let mut found = Items::new();
    for (g, v) in plan.globals.iter().filter(|x| plan.own.contains(x.0)) {
        let (one, open) = (Types::rust(&v.one, ""), unsized_(v.text));
        let kind = if v.count == 1 && (!v.text.contains('[') || v.text.contains("(*") && !open) { one } else { format!("[{one}; {}]", if open { 256 } else { v.count }) }; // 256: only the file that defines it knows the length
        let own = plan.renamed(g);
        let about = if own != *g { format!(", {g} of {}", plan.unit) } else { String::new() };
        found.insert(own.clone(), format!("/// C: {}{about}\npub static {}: Global<{kind}> = Global::new();", v.text, ident(&own)));
    }
    let mut calls = Items::new();
    let mut add = |f: &str, sig: &Sig| {
        let f = plan.alias.get(f).map_or(f, |x| x);
        let kinds: Vec<String> = sig.takes.iter().map(|x| Types::rust(&x.1, "")).collect();
        let names: Vec<String> = sig.takes.iter().map(|x| ident(x.0)).collect();
        let back = returns(&sig.back);
        let takes: Vec<String> = names.iter().zip(&kinds).map(|(n, k)| format!("{n}: {k}")).collect();
        let (names, kinds) = (names.join(", "), kinds.join(", "));
        calls.insert(f.into(), format!("pub unsafe extern \"C-unwind\" fn {}({}){back} {{\n    if let Some(at) = stand_in(\"{f}\") {{\n        return std::mem::transmute::<usize, unsafe extern \"C\" fn({kinds}){back}>(at)({names});\n    }}\n    panic!(\"{f} is not ported yet\") // PORT {f}({names})\n}}", ident(f), takes.join(", ")));
    };
    for (f, sig) in plan.fakes.iter().filter(|x| plan.own.contains(x.0)) {
        match plan.variants.get(f) {
            Some(all) => all.iter().for_each(|(f, sig)| add(f, sig)),
            None => add(f, sig),
        }
    }
    plan.elsewhere.iter().for_each(|(f, sig)| add(f, sig));
    calls.extend([("to_32", TO_32), ("is_it", IS_IT), ("theirs", THEIRS)].map(|(k, v)| (k.into(), v.into())));
    if !plan.src.fixed.is_empty() {
        calls.insert("arm_div".into(), ARM_DIV.into());
    }
    let mut types = plan.types.rust_items(&plan.src, &plan.shape);
    types.insert("c_at".into(), C_AT.into());
    IndexMap::from([("c_types.rs", types), ("c_globals.rs", found), ("c_calls.rs", calls)])
}

// ---- The shared files ----

fn is_number(x: &str) -> bool {
    matches!(x, "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64")
}

static HEAD_OF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^pub unsafe extern "C-unwind" fn ((?:r#)?\w+)\(([^\n]*)\)(?: -> ([^\n{]+?))? \{"#).unwrap());

/// Of `a: u8, b: *mut Task`: u8 and *mut Task.
pub fn types_of(takes: &str) -> Vec<String> {
    re!(NAME, r"\A(?:mut )?(?:r#)?\w+: ");
    let (mut parts, mut from, mut at) = (vec![], 0, 0);
    while let Some(i) = takes[at..].find(", ") {
        at += i + 2;
        if NAME.is_match(&takes[at..]) {
            parts.push(&takes[from..at - 2]);
            from = at;
        }
    }
    parts.push(&takes[from..]);
    parts.into_iter().filter(|x| !x.is_empty()).map(|x| x.split_once(": ").map_or(x, |x| x.1).to_owned()).collect()
}

/// Points calls to functions that now have a port at that port.
pub fn join_ports(path: &Path, ported: &Ported) -> Res<()> {
    re!(PORT, r#"(?m)^    panic!\("\w+ is not ported yet"\) // PORT (\w+)\((.*)\)$"#);
    let text = any_text(path)?;
    type Heads = HashMap<String, (Vec<String>, String, bool)>;
    let mut files: HashMap<&str, Heads> = HashMap::new();
    for (module, _) in ported.values().filter(|_| PORT.is_match(&text)) {
        if !files.contains_key(module.as_str()) {
            let file = path.with_file_name(format!("{module}.rs"));
            let text = if file.is_file() { any_text(&file)? } else { String::new() };
            files.insert(module, HEAD_OF.captures_iter(&text).map(|m| (m[1].to_owned(), (types_of(&m[2]), m.get(3).map_or("", |x| x.as_str()).to_owned(), m[2].starts_with("rom2rust_more: ") || m[2].contains(" rom2rust_more: ")))).collect());
        }
    }
    let nothing = (vec![], String::new(), false);
    let new = PORT.replace_all(&text, |m: &Captures| {
        let (f, given) = (&m[1], m[2].split(", ").filter(|x| !x.is_empty()).collect::<Vec<_>>());
        let Some((module, name)) = ported.get(f) else {
            let Some((module, name)) = f.rfind("__").and_then(|i| ported.get(&f[..i])) else { return m[0].to_owned() }; // one kind of call to a function that takes any number of arguments
            let (wants, _, more) = files[module.as_str()].get(&ident(name)).unwrap_or(&nothing);
            if wants.len() > given.len() + 1 || !more {
                return m[0].to_owned();
            }
            let n = wants.len() - 1;
            let rest: Vec<String> = given[n..].iter().map(|x| format!("{x} as u64")).chain(["0".into()]).collect();
            let first: Vec<&str> = given[..n].iter().copied().chain(["more.as_ptr() as *mut i8"]).collect();
            return format!("    {{ let more = [{}]; crate::{module}::{}({}) }} // PORT {f}({})", rest.join(", "), ident(name), first.join(", "), &m[2]);
        };
        let (wants, gives, _) = files[module.as_str()].get(&ident(name)).unwrap_or(&nothing);
        let start = m.get(0).unwrap().start();
        let from = text[..start].rfind("\n// ITEM ").unwrap_or(text.len() - 1);
        let head = if from < start { HEAD_OF.captures(&text[from..start]) } else { None };
        let (have, back) = head.map_or((vec![], String::new()), |h| (types_of(&h[2]), h.get(3).map_or("", |x| x.as_str()).to_owned()));
        let mut given: Vec<String> = given.into_iter().map(str::to_owned).collect();
        if given.len() == wants.len() && given.len() == have.len() { // one file says `s8 Index();` and the function itself is a u8: C turns one into the other
            for ((x, a), b) in given.iter_mut().zip(&have).zip(wants).filter(|((_, a), b)| a != b) {
                if is_number(a) && is_number(b) {
                    *x += &format!(" as {b}");
                } else if (a == "*const core::ffi::c_void" && b.starts_with("*const "))
                    || (a == "*mut core::ffi::c_void" && b.starts_with("*mut "))
                {
                    // A forward declaration may be opaque in the caller's translation unit.
                    *x += ".cast()";
                }
            }
        }
        format!("    crate::{module}::{}({}){}", ident(name), given.join(", "), if back != *gives && is_number(&back) && is_number(gives) { format!(" as {back}") } else { String::new() })
    });
    if new != text { write_plain(path, &new) } else { Ok(()) }
}

/// The opposite of join_ports, for a port that is taken out.
pub fn part_ports(path: &Path, module: &str, exports: &Items) -> Res<()> {
    re!(AS, r" as [iu][0-9]+|\.cast\(\)");
    let text = any_text(path)?;
    if !text.contains(&format!("crate::{module}::")) {
        return Ok(());
    }
    let mut new = text.clone();
    for (alias, name) in exports {
        let port = format!("crate::{module}::{}", regex::escape(&ident(name)));
        let more = Regex::new(&format!(r"(?m)^    \{{ let more = .*; {port}\(.*\) \}} // PORT (\w+)(\(.*\))$")).unwrap();
        new = more.replace_all(&new, r#"    panic!("${1} is not ported yet") // PORT ${1}${2}"#).into_owned();
        let one = Regex::new(&format!(r"(?m)^    {port}\((.*)\)(?: as \w+)?$")).unwrap();
        new = one.replace_all(&new, |m: &Captures| format!("    panic!(\"{alias} is not ported yet\") // PORT {alias}({})", AS.replace_all(&m[1], ""))).into_owned();
    }
    if new != text { write_plain(path, &new) } else { Ok(()) }
}

/// `extern struct Task gTasks[]` and `struct Task gTasks[16]` are the same array.
fn any_length(declaration: &str) -> String {
    re!(LENGTH, r"\s*\[\d*\]");
    LENGTH.replace(declaration, "[]").into_owned()
}

/// A function without the names of its parameters: one file may call it `u8 Step(u32);` and another `u8 Step(u32 idx)`.
fn unnamed(item: &str) -> String {
    re!(HEAD, r"(?m)^pub [^\n]*?\bfn (?:r#)?\w+\(([^\n]*)\)");
    re!(NAME, r"(?:\A|, )(?:mut )?((?:r#)?\w+): ");
    let Some(head) = HEAD.captures(item).map(|m| m[1].to_owned()) else { return item.into() };
    let mut item = item.to_owned();
    for (i, m) in NAME.captures_iter(&head).enumerate() {
        let name = Regex::new(&format!(r"(\A|[^\w#]){}\b", regex::escape(&m[1]))).unwrap();
        item = name.replace_all(&item, format!("${{1}}p{i}_")).into_owned();
    }
    item
}

/// A global that is one pointer to a struct, without saying to which. The line above it, `/// C: ...`, has that.
fn unseen(item: &str) -> String {
    re!(POINTER, r"(: Global<\*mut )(?:core::ffi::)?\w+(> =)");
    if item.starts_with("/// C: struct ") { POINTER.replace_all(item, "${1}_${2}").into_owned() } else { item.into() }
}

/// Where the text of this item stands.
pub fn item_at(text: &str, name: &str) -> Option<(usize, usize)> {
    let mark = format!("// ITEM {name}\n");
    let mut from = 0;
    loop {
        let at = from + text[from..].find(&mark)?;
        from = at + mark.len();
        if at == 0 || text[..at].ends_with('\n') {
            return Some((from, from + text[from..].find("\n// END\n")?));
        }
    }
}

/// Puts these items into a shared file. One that is there already stays, or gives way to one that knows more. An error when the two cannot be the same thing.
pub fn add_items(path: &Path, items: &Items) -> Res<()> {
    re!(REAL, r#"panic!\("rom2rust_real is not ported yet"\).*"#);
    re!(REAL_HEAD, r"fn rom2rust_real\((\w+)");
    re!(STRUCT, r"pub struct .*");
    let there = if path.is_file() { Some(any_text(path)?) } else { None };
    let name = file_name(path);
    let mut text = match &there { Some(x) => x.clone(), None => HEADS.iter().find(|x| x.0 == name).ok_or(format!("{name} is no shared file."))?.1.to_owned() };
    let first = |x: &str| x.split('\n').next().unwrap_or("").to_owned();
    for (name, item) in items {
        let mut item = item.clone();
        if name == "rom2rust_real" && path.with_file_name("c_data.rs").is_file() && let Some(arg) = REAL_HEAD.captures(&item).map(|m| m[1].to_owned()) { // what a 32-bit pointer of a script stands for
            item = REAL.replace_all(&item, regex::NoExpand(&format!("crate::c_data::real({arg}).cast()"))).into_owned();
        }
        let Some((from, to)) = item_at(&text, name) else {
            text += &format!("\n// ITEM {name}\n{item}\n// END\n");
            continue;
        };
        let was = &text[from..to];
        let (old, new) = (first(was), first(&item));
        let c = |x: &str| x.starts_with("/// C: ");
        let raw = old.starts_with("/// Raw bytes");
        let structs = |x: &str| STRUCT.find_iter(x).map(|m| m.as_str().to_owned()).collect::<Vec<_>>();
        let replace = if old != new && c(&old) && any_length(&old) == any_length(&new) && format!("{old}{new}").contains("[]") {
            !new.contains("[]") // this file knows the length
        } else if name == "bits" || old == new && (new.contains("[]") || raw && structs(was) == structs(&item)) || raw && new.starts_with("#[repr(C") {
            true // the last: an older pipeline did not know the fields yet
        } else if old != new && c(&old) && c(&new) && was[old.len()..] == item[new.len()..] {
            false // `void (*gNext)(void);` in one header and `Callback gNext;` in another
        } else if old == new && unseen(was) == unseen(&item) {
            !item.contains("c_void") // a pointer to a struct that only one of the two files can look into
        } else if matches!(name.as_str(), "to_32" | "is_it" | "theirs" | "arm_div") {
            was != item && !was.contains("crate::") // not from the original but the pipeline's own. The whole program may have led it to its own parts: that stays
        } else if unnamed(was) != unnamed(&item) && !was.contains("crate::port_") {
            return Err(format!("Two different C declarations are called {name}."));
        } else {
            false
        };
        if replace {
            text.replace_range(from..to, &item);
        }
    }
    if there.as_ref() != Some(&text) { write_plain(path, &text) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_pointer_wrapper_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c_calls.rs");
        let stub = "\n// ITEM read\npub unsafe extern \"C-unwind\" fn read(arg0: *const core::ffi::c_void) -> i32 {\n    panic!(\"read is not ported yet\") // PORT read(arg0)\n}\n// END\n";
        std::fs::write(&path, stub).unwrap();
        std::fs::write(dir.path().join("port_a.rs"), "pub unsafe extern \"C-unwind\" fn read(buf: *const Buffer) -> i32 { 0 }\n").unwrap();
        let ports = [("read".into(), ("port_a".into(), "read".into()))].into_iter().collect();
        join_ports(&path, &ports).unwrap();
        assert!(any_text(&path).unwrap().contains("crate::port_a::read(arg0.cast())"));
        part_ports(&path, "port_a", &items("read", "read".into())).unwrap();
        assert_eq!(any_text(&path).unwrap(), stub);
    }

    fn items(name: &str, text: String) -> Items {
        [(name.into(), text)].into_iter().collect()
    }

    #[test]
    fn the_file_that_knows_the_length_of_an_array_wins() {
        let item = |c: &str, n: u32| items("gTasks", format!("/// C: struct Task{c}\npub static gTasks: Global<[Task; {n}]> = Global::new();"));
        for turned in [false, true] {
            let t = tempfile::tempdir().unwrap();
            let file = t.path().join("c_globals.rs");
            let mut both = [item("[]", 256), item("[16]", 16)];
            if turned { both.reverse() }
            both.iter().for_each(|x| add_items(&file, x).unwrap());
            let text = any_text(&file).unwrap();
            assert!(text.matches("static gTasks").count() == 1 && text.contains("Global<[Task; 16]>"), "{text}");
        }
    }

    #[test]
    fn one_function_that_two_files_declare() {
        let t = tempfile::tempdir().unwrap();
        let item = |a: &str, b: &str, kind: &str, call: &str| items("Step", format!("pub unsafe extern \"C-unwind\" fn Step({a}: {kind}, {b}: *mut u8) -> u8 {{\n    f({call})\n}}"));
        let add = |x| add_items(&t.path().join("c_calls.rs"), &x);
        add(item("a0", "a1", "u32", "a0, a1")).unwrap();
        add(item("idx", "p", "u32", "idx, p")).unwrap(); // only the names differ
        assert!(add(item("idx", "p", "u16", "idx, p")).is_err());
        assert!(add(item("idx", "p", "u32", "p, idx")).is_err());
    }

    #[test]
    fn a_struct_that_only_one_file_knows() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("c_globals.rs");
        for name in ["core::ffi::c_void", "Seen", "core::ffi::c_void"] {
            add_items(&file, &items("gSeen", format!("/// C: struct Seen *\npub static gSeen: Global<*mut {name}> = Global::new();"))).unwrap();
        }
        assert!(any_text(&file).unwrap().contains("Global<*mut Seen>"));
    }

    #[test]
    fn what_is_said_about_a_global() {
        let said = |c: &str, t: &str| place("gX", &format!("/// C: {c}\npub static gX: Global<{t}> = Global::new();")).unwrap();
        assert_eq!(said("u8", "u8"), "//   gX.get(): *mut u8");
        assert_eq!(said("u8[4]", "[u8; 4]"), "//   gX.get(): *mut [u8; 4]");
        assert!(said("struct Monster[4][6]", "[Monster; 24]").contains("[a][b] of the C is number a * 6 + b"));
        assert!(said("u8[4][2][3]", "[u8; 24]").contains("[a][b][c] of the C is number a * 6 + b * 3 + c"));
        assert!(said("const u8[3], sColors of src/x.c", "[u8; 3]").ends_with("// sColors in the C"));
        assert_eq!(said("u8[][]", "[u8; 256]"), "//   gX.get(): *mut [u8; 256]");
    }
}
