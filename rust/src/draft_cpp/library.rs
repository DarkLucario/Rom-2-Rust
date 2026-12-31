//! What a project uses of libraries that are not part of it. Every use is noted with its exact types.
//! `gather.rs` writes all of them to `library.rs`, so the drafts can be checked and the list says
//! what has to be written by hand or replaced. Nothing in it works before that is done.
use super::{Ctx, types};
use crate::ast::N;
use std::collections::BTreeMap;

/// How the names begin of what says that a class can be kept in an archive.
pub const SAVED: &str = "cpp_saved_";

pub const MODULE: &str = "crate::cpp::library";

/// A variable that C++ makes when the program starts. Rust makes it when it is used first.
/// The text of `own.rs`, which goes into every port.
pub const OWN: &str = concat!(include_str!("own.rs"), include_str!("holds.rs"), include_str!("says.rs"), include_str!("waits.rs"), include_str!("half.rs"), include_str!("picks.rs"), include_str!("spans.rs"), include_str!("clib.rs"), include_str!("flows.rs"), include_str!("files.rs"), include_str!("saves.rs"), include_str!("ciphers.rs"), include_str!("locks.rs"), include_str!("sums.rs"));

pub const GLOBAL: &str = "
pub struct CppGlobal<T> {
    once: std::sync::Once,
    held: std::cell::UnsafeCell<std::mem::MaybeUninit<T>>,
    make: fn() -> T,
}

// As in C++, the program itself has to see to it that threads do not meet here.
unsafe impl<T> Sync for CppGlobal<T> {}

impl<T> CppGlobal<T> {
    pub const fn new(make: fn() -> T) -> Self {
        Self { once: std::sync::Once::new(), held: std::cell::UnsafeCell::new(std::mem::MaybeUninit::uninit()), make }
    }
    /// For one in a function, which is made when the program first comes to it.
    pub const fn later() -> Self {
        Self::new(|| unreachable!())
    }
    pub fn start(&self, make: impl FnOnce() -> T) {
        self.once.call_once(|| unsafe { (*self.held.get()).write(make()); });
    }
    /// Where it will stand, before it is made.
    pub fn room(&self) -> *mut T {
        self.held.get().cast()
    }
    pub fn at(&self) -> *mut T {
        self.once.call_once(|| unsafe { (*self.held.get()).write((self.make)()); });
        self.held.get().cast()
    }
}
";

/// Rust name -> its declaration.
pub type Needs = BTreeMap<String, String>;

/// A name of at most 80 letters. A longer one keeps its start and gets a number that depends on all of it.
fn sum(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

fn short(name: &str) -> String {
    if name.len() <= 80 {
        return crate::types::ident(name);
    }
    format!("{}_{:08x}", &name[..70], sum(name) as u32)
}

fn note(ctx: &Ctx<'_>, name: &str, said: String) {
    ctx.known.needs.borrow_mut().entry(name.to_owned()).or_insert(said);
}

/// Something that `keys.rs` writes, in place of what stood there.
pub fn add(name: &str, said: String, ctx: &Ctx<'_>) {
    ctx.known.needs.borrow_mut().insert(name.to_owned(), said);
}

pub fn has(name: &str, ctx: &Ctx<'_>) -> bool {
    ctx.known.needs.borrow().contains_key(name)
}

/// The type `base`, when it is not one of the project.
pub fn of_type(base: &str, ctx: &Ctx<'_>) -> Option<String> {
    if !ctx.known.places.project || base.starts_with("(lambda at ") || base.contains("type-parameter") || base.contains("...") {
        return None;
    }
    if let Some(is) = ctx.known.places.sugar(base).filter(|is| !types::has_word(is, base)) {
        let is = types::map_cpp_type(is, ctx);
        // Another file may only know the name.
        let name = short(&types::mangle_template_type(base.trim_start_matches("::")));
        if !is.contains(&format!("::{name}")) && !is.contains('_') | is.contains("::") && ctx.known.places.type_(base, "").is_none() {
            ctx.known.needs.borrow_mut().insert(name.clone(), format!("/// `{base}`\npub type {name} = {is};"));
        }
        return Some(is);
    }
    let base = base.trim_start_matches("::");
    if let Some((outer, last)) = base.rsplit_once("::") && !last.contains(['<', '>', '(']) && !base.starts_with("std::") && ctx.known.places.type_(base, "").is_none()
        && let Some(is) = ctx.known.places.sugar(outer).or_else(|| ctx.known.places.local_alias.get(outer).copied()).filter(|is| !is.is_empty() && !types::has_word(is, outer)) && let Some(own) = ctx.known.places.type_(&format!("{is}::{last}"), "") {
        return Some(own.clone());
    }
    // Clang leaves out `std::` where the library itself says the type.
    if base.split_once('<').map_or(matches!(base, "string_view" | "format_args"), |(name, _)| types::STANDARD.contains(&name)) {
        let is = types::map_cpp_type(&format!("std::{base}"), ctx);
        if !is.starts_with(MODULE) {
            return Some(is);
        }
    }
    let parts = types::split_top(base, "::");
    let last = parts.last()?.split('<').next()?.trim();
    if last.is_empty() || !last.starts_with(|c: char| c.is_alphabetic() || c == '_') {
        return None;
    }
    // One of its own that was not found is a fault here, and has to stay visible.
    let around = parts.len().checked_sub(2).map(|i| parts[i].split('<').next().unwrap_or_default().trim());
    if let Some(number) = ctx.known.places.foreign_enums.get(&format!("{}::{last}", around.unwrap_or_default())) {
        return Some(types::map_cpp_type(number, ctx));
    }
    // `CryptoPP::byte` is only a number.
    if parts.len() == 2 && !base.starts_with("std::") && !base.contains('<') && !ctx.known.places.declared.contains(&format!("{}::{last}", around.unwrap_or_default()))
        && let Some(is) = ctx.known.places.sugar(last).filter(|is| !types::has_word(is, last)).map(|is| types::map_cpp_type(is, ctx)).filter(|is| super::known::is_plain(is) && !is.starts_with(['*', '['])) {
        return Some(is);
    }
    // `Selector` in the class that has it: the library's only one of that name.
    if around.is_none() && !ctx.known.places.declared.contains(last) && !ctx.known.places.foreign.iter().any(|f| f.rsplit("::").next() == Some(last)) {
        let end = format!("::{last}");
        let all: std::collections::BTreeSet<&str> = ctx.known.places.foreign_enums.iter().filter(|(name, _)| name.ends_with(&end)).map(|(_, n)| *n).collect();
        if all.len() == 1 {
            return all.first().map(|n| types::map_cpp_type(n, ctx));
        }
    }
    let own = &ctx.known.places.declared;
    if !base.starts_with("std::") && around.map_or_else(|| own.contains(last), |a| own.contains(&format!("{a}::{last}"))) {
        return None;
    }
    let name = short(&types::mangle_template_type(base));
    note(ctx, &name, format!("/// `{base}`\n#[derive(Clone, Default)]\npub struct {name};"));
    Some(format!("{MODULE}::{name}"))
}

fn stub(name: &str, of: &str, body: Option<String>, given: &[String], result: &str, ctx: &Ctx<'_>) -> String {
    let list: Vec<String> = given.iter().enumerate().map(|(i, ty)| format!("p{i}: {ty}")).collect();
    let gives = if result == "()" { String::new() } else { format!(" -> {result}") };
    let does = body.map_or_else(|| format!("unimplemented!(\"{}\")", of.escape_default()), |b| format!("unsafe {{ {b} }}"));
    // Only this function knows its own types, so what the library does with them stands in it too.
    let here = |ty: &str| ty.split("::").enumerate().any(|(i, part)| part.split(|c: char| !(c.is_alphanumeric() || c == '_')).enumerate().any(|(k, w)| (i == 0 || k > 0) && ctx.types_here.contains(w)));
    if given.iter().map(String::as_str).chain([result]).any(here) {
        return format!("({{ use crate::cpp::cpp_own::*; unsafe fn {name}({}){gives} {{ {does} }} {name} }})", list.join(", "));
    }
    note(ctx, name, format!("/// `{of}`\npub fn {name}({}){gives} {{ {does} }}", list.join(", ")));
    format!("{MODULE}::{name}")
}

/// The type of each enum in the drafts, by its path. `texts` are the modules by name.
pub fn numbers<'t>(texts: impl Iterator<Item = (&'t str, &'t str)>) -> std::collections::HashMap<String, &'t str> {
    let mut found = std::collections::HashMap::new();
    for (module, text) in texts {
        let mut inside: Vec<&str> = Vec::new();
        for line in text.lines() {
            let bare = line.trim_start();
            let depth = (line.len() - bare.len()) / 4;
            if let Some(name) = bare.strip_prefix("pub mod ").and_then(|l| l.strip_suffix(" {")).filter(|_| depth <= inside.len()) {
                inside.truncate(depth);
                inside.push(name);
            } else if let Some((name, is)) = bare.strip_prefix("pub type ").and_then(|l| l.strip_suffix(';')?.split_once(" = ")).filter(|_| depth <= inside.len())
                && matches!(is, "u8" | "u16" | "u32" | "u64" | "i8" | "i16" | "i32" | "i64") {
                let path: String = inside[..depth].iter().map(|m| format!("{m}::")).collect();
                found.insert(format!("crate::cpp::{module}::{path}{name}"), is);
            }
        }
    }
    found
}

/// Methods of objects whose own name is so long already that nothing of the method's is left.
const LONG_OWNERS: [&str; 16] = ["get", "reset", "release", "swap", "emplace", "emplace_back", "push_back", "erase", "insert", "find", "op_arrow", "op_deref", "op_assign", "value", "begin", "end"];

/// A stub that an earlier draft made, now that the body for it is known. So no file is drafted again only for that.
pub fn filled(code: &str, numbers: &std::collections::HashMap<String, &str>) -> Option<String> {
    let (said, line) = code.strip_prefix("/// `")?.split_once("`\npub fn ")?;
    let (head, _) = line.split_once(" { unimplemented!(\"")?;
    if line.contains('\n') {
        return None;
    }
    let (name, rest) = head.split_once('(')?;
    let mut depth = 1;
    let end = rest.char_indices().find(|(_, c)| { match c { '(' => depth += 1, ')' => depth -= 1, _ => {} } depth == 0 })?.0;
    let given: Vec<String> = types::split_top(&rest[..end], ",").iter().filter_map(|p| Some(p.trim().split_once(": ")?.1.to_owned())).collect();
    let result = rest[end + 1..].strip_prefix(" -> ").unwrap_or("()");
    let plain = |ty: &str| {
        let (mut out, mut rest) = (String::new(), ty);
        while let Some(from) = rest.find("crate::cpp::") {
            let path = &rest[from..];
            let end = path.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | ':' | '#'))).unwrap_or(path.len());
            out += &rest[..from];
            out += numbers.get(&path[..end]).copied().unwrap_or(&path[..end]);
            rest = &path[end..];
        }
        out + rest
    };
    let mut head = head.to_owned();
    let (mut kinds, gives) = (given.iter().map(|g| plain(g)).collect::<Vec<_>>(), plain(result));
    let body = if said.contains(": made from ") {
        super::bodies::made(result, &given)
    } else if let Some((of, whole)) = said.split_once(": ") {
        let params = crate::compare_cpp::split_fn_signature(whole)?.1;
        super::bodies::free(of, whole, &params, &kinds, &gives)
    } else {
        // A method: its name stands between that of the class and those of what it is given.
        let ty = given.first()?.strip_prefix("*mut ")?;
        let owner = types::mangle_template_type(&ty.replace(&format!("{MODULE}::"), "").replace("crate::cpp::", ""));
        let more = types::mangle_template_type(&given[1..].iter().map(|g| if g.starts_with('&') && !g.starts_with("&'static") { format!("ref {g}") } else { g.clone() }).collect::<Vec<_>>().join(" ").replace("crate::cpp::", "").replace("*const", "ptr").replace("*mut", "mut"));
        // A long name was cut and got a number, so the method is what makes that very name again.
        let whole = |own: &str| short(format!("{owner}_{own}_{more}").trim_end_matches('_'));
        let after = name.strip_prefix(owner.as_str()).and_then(|r| r.strip_prefix('_')).unwrap_or_default();
        let ends = after.char_indices().filter(|(_, c)| *c == '_').map(|(i, _)| &after[..i]).chain([after]);
        let own = ends.filter(|e| !e.is_empty()).chain(LONG_OWNERS).find(|own| whole(own) == name)?;
        // The predicate of a wait is a yes or no, also where its lambda had no type to show.
        if kinds.last().is_some_and(|k| k == "impl Sized") && ty.ends_with("::CppSignal") {
            let last = kinds.len() - 1;
            kinds[last] = "impl Fn() -> bool".into();
            head = head.replacen("impl Sized", "impl Fn() -> bool", 1);
        }
        // An operator is known under its sign there.
        let sign = [("op_sub", "operator-"), ("op_add", "operator+"), ("op_mul", "operator*"), ("op_arrow", "operator->"), ("op_index", "operator[]"), ("op_eq", "operator=="), ("op_lt", "operator<")];
        let sign = sign.iter().find(|(said, _)| *said == own).map(|(_, sign)| *sign);
        super::bodies::method(&plain(ty), own, &kinds, &gives).or_else(|| super::bodies::method(&plain(ty), sign?, &kinds, &gives))
    }?;
    Some(format!("/// `{said}`\npub fn {head} {{ unsafe {{ {body} }} }}"))
}

/// The types of a library that are more than a name here.
pub fn shaped(needs: &mut std::collections::BTreeMap<String, String>) {
    for (name, code) in super::machine::ROWS {
        if let Some(said) = needs.get_mut(name) {
            *said = format!("/// `__{name}`\n{code}");
        }
    }
}

/// How the names of the fields begin that the project uses of a library's struct. `gather.rs` puts them into it.
pub const FIELD: &str = "field::";

/// A struct or union without a name that stands in a file of a library.
pub fn unnamed(name: &str, ctx: &Ctx<'_>) -> String {
    let name = short(name);
    note(ctx, &name, format!("/// Without a name\n#[derive(Clone, Default)]\npub struct {name};"));
    format!("{MODULE}::{name}")
}

pub fn field(object: &str, name: &str, of: &super::known::Field<'_>, ctx: &Ctx<'_>) {
    let object = types::map_cpp_type(object, ctx);
    // `T *const`: a pointer that is `const` itself.
    let object = object.trim_start_matches("*const ").trim_start_matches("*mut ");
    let Some(object) = object.strip_prefix(MODULE).and_then(|o| o.strip_prefix("::")) else { return };
    let plain = types::map_held(of.said, ctx);
    let value = types::default_value_for(&plain);
    let (ty, value) = if of.wrapped { (format!("std::mem::ManuallyDrop<{plain}>"), format!("std::mem::ManuallyDrop::new({value})")) } else { (plain, value) };
    note(ctx, &format!("{FIELD}{object}::{name}"), format!("pub {name}: {ty},\n{name}: {value},{}", if of.in_union { "\nunion" } else { "" }));
}

/// Clang says every conversion. So where a parameter and its argument have none between them, but
/// other types, one is only another name of the other.
pub fn same(param: &str, arg: &str, ctx: &Ctx<'_>) {
    if !ctx.known.places.project {
        return;
    }
    // What a function takes keeps its `const`.
    let clean = |t: &str| {
        let t = t.trim().trim_end_matches(['&', ' ']);
        types::map_cpp_type(&if t.contains("(*)(") { t.to_owned() } else { types::strip_cv(t) }, ctx)
    };
    let (a, b) = (clean(param), clean(arg));
    let (mut a, mut b) = (a.as_str(), b.as_str());
    while let (Some(x), Some(y)) = (a.strip_prefix("*mut ").or_else(|| a.strip_prefix("*const ")), b.strip_prefix("*mut ").or_else(|| b.strip_prefix("*const "))) {
        (a, b) = (x, y);
    }
    let bare = |t: &str| t.strip_prefix(MODULE).and_then(|t| t.strip_prefix("::")).filter(|t| t.chars().all(|c| c.is_alphanumeric() || c == '_')).map(str::to_owned);
    let whole = |t: &str| !t.is_empty() && t != "()" && !t.starts_with('[') && !t.contains("dyn ") && !t.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == "_");
    if a == b || !whole(a) || !whole(b) {
        return;
    }
    let (name, is) = match (bare(a), bare(b)) {
        (Some(name), _) => (name, b),
        (None, Some(name)) => (name, a),
        _ => return,
    };
    if !is.contains(&format!("::{name}")) {
        ctx.known.needs.borrow_mut().insert(name.clone(), format!("/// Another name.\npub type {name} = {is};"));
    }
}

/// How the names of functions begin that the project only declares. `gather.rs` takes those that no file defines.
pub const DECLARED: &str = "names::";

/// How the names of versions of templates begin that this file only names.
pub const UNMADE: &str = "unmade::";

/// `gather.rs` gives an empty type to those that no file makes: C++ never looks into them.
pub fn unmade(path: &str, said: &str, ctx: &Ctx<'_>) {
    if let Some(at) = path.strip_prefix("crate::cpp::") && let Some(name) = at.rsplit("::").next() && !at.contains("type_parameter") {
        note(ctx, &format!("{UNMADE}{at}"), format!("/// `{said}`: named, but no file of the project makes it.\n#[derive(Clone, Default)]\npub struct {name};"));
    }
}

/// `names::A::b`, noted under that name and written as `A_b`.
fn only_declared(path: &str, ctx: &Ctx<'_>, item: impl FnOnce(&str) -> String) {
    if let Some(short_path) = path.strip_prefix("crate::cpp::") {
        let flat = short_path.trim_start_matches(DECLARED).replace("::", "_").replace("r#", "");
        note(ctx, short_path, format!("/// `{}`: declared, but no file of the project defines it.\n{}", short_path.trim_start_matches(DECLARED), item(&flat)));
    }
}

/// A class that is only announced in this file.
pub fn announced(path: &str, ctx: &Ctx<'_>) {
    if ctx.known.places.project && ctx.known.places.announced.contains(path) {
        only_declared(path, ctx, |flat| format!("#[derive(Clone, Default)]\npub struct {flat};"));
    }
}

/// A function of the system or a variable that a file of the project only declares.
pub fn system<'a>(target: N<'a>, ctx: &Ctx<'a>) {
    if !ctx.known.places.project {
        return;
    }
    let Some(path) = ctx.known.places.value(ctx.known.first(target.id)).or_else(|| ctx.known.places.value(target.id)) else { return };
    if target.kind == "VarDecl" && let Some(path) = path.strip_prefix("(*").and_then(|p| p.strip_suffix(".at())")).filter(|p| p.contains("::names::")) {
        let ty = types::map_held(target.plain_type(), ctx);
        let value = super::crypto::value(target.name(), &ty);
        only_declared(path, ctx, |flat| format!("pub static {flat}: CppGlobal<{ty}> = CppGlobal::new(|| {});", value.map_or_else(|| format!("unimplemented!(\"{flat}\")"), str::to_owned)));
    }
    if target.kind != "FunctionDecl" || !ctx.known.places.plain.contains(target.id) || !path.contains("::names::") {
        return;
    }
    let Some((result, params)) = crate::compare_cpp::split_fn_signature(target.plain_type()) else { return };
    if params.contains(&"...") {
        return;
    }
    let given: Vec<String> = params.iter().enumerate().map(|(i, p)| format!("p{i}: {}", types::map_held(p, ctx))).collect();
    let result = types::map_held(result, ctx);
    let gives = if result == "()" { String::new() } else { format!(" -> {result}") };
    only_declared(path, ctx, |flat| format!("pub fn {flat}({}){gives} {{ unimplemented!(\"{flat}\") }}", given.join(", ")));
}

/// `&Class::method` of a library: a function that takes the object first.
pub fn pointed(path: &str, ty: &str, ctx: &Ctx<'_>) -> Option<String> {
    let (given, gives) = ty.strip_prefix("Option<")?.strip_suffix('>')?.trim_start_matches("unsafe ").strip_prefix("fn(")?.rsplit_once(')')?;
    let name = short(&format!("{}_of_{}", path.rsplit("::").next()?, types::mangle_template_type(&given.replace("crate::cpp::", ""))));
    let given: Vec<String> = types::split_top(given, ",").iter().enumerate().map(|(i, t)| format!("p{i}: {}", t.trim())).collect();
    note(ctx, &name, format!("/// A method that is pointed to.\npub fn {name}({}){gives} {{ unimplemented!(\"{name}\") }}", given.join(", ")));
    Some(format!("Some({MODULE}::{name} as {})", ty.strip_prefix("Option<")?.strip_suffix('>')?))
}

/// The type with a number for every enum of the project, which is only another name for it.
fn plainly(ty: &str, ctx: &Ctx<'_>) -> String {
    let (mut out, mut rest) = (String::new(), ty);
    while let Some(from) = rest.find("crate::cpp::") {
        let path = &rest[from..];
        let end = path.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | ':' | '#'))).unwrap_or(path.len());
        out += &rest[..from];
        out += &ctx.known.places.enum_numbers.get(&path[..end]).map_or_else(|| path[..end].to_owned(), |n| types::map_cpp_type(n, ctx));
        rest = &path[end..];
    }
    out + rest
}

/// `std::ranges::any_of(all, test)`: the name is an object there, whose call takes the whole container.
pub fn over<'a>(kids: &[N<'a>], call: N<'a>, ctx: &mut Ctx<'a>) -> Option<Result<String, String>> {
    let (object, args) = kids.split_first()?;
    let named = super::expr::bare(*object).refers().filter(|r| ctx.known.places.project && !ctx.known.places.own.contains(r.id))?;
    let known = ctx.known.clone();
    let name = match known.places.ranges.get(named.id) {
        Some(name) => name.as_str(),
        None if named.kind == "VarDecl" => named.name(),
        None => return None,
    };
    let args: Vec<N<'a>> = args.iter().filter(|a| a.kind != "CXXDefaultArgExpr").copied().collect();
    let all = types::map_cpp_type(&types::strip_cv(args.first()?.plain_type().trim_end_matches(['&', ' '])), ctx);
    let mut given = vec![format!("*const {all}")];
    for a in &args[1..] {
        let ty = types::map_cpp_type(&types::strip_cv(a.plain_type().trim_end_matches(['&', ' '])), ctx);
        let ty = Some(&ty).filter(|t| t.contains("lambda")).and_then(|_| super::templates::says(*a, ctx)).unwrap_or(ty);
        given.push(if a.category == "lvalue" && !ty.starts_with(types::FUNCTION) && !ty.starts_with("impl ") { format!("*const {ty}") } else { ty });
    }
    let result = types::map_held(call.plain_type(), ctx);
    // `for_each_result<…>`: where all of it stopped. Nobody takes that, or the compiler says so.
    let result = if result.contains(MODULE) || result.contains("lambda") || result == "_" { "()".to_owned() } else { result };
    let body = super::bodies::over(name, &given.iter().map(|g| plainly(g, ctx)).collect::<Vec<_>>(), &plainly(&result, ctx))?;
    let mut said = Vec::new();
    for (i, a) in args.iter().enumerate() {
        match super::expr::draft_expr(*a, ctx) {
            Ok(v) => said.push(if i == 0 || given[i].starts_with("*const ") && a.category == "lvalue" { format!("&raw const {v}") } else if given[i].starts_with(types::FUNCTION) && a.category == "lvalue" { format!("({v}).clone()") } else { v }),
            Err(why) => return Some(Err(why)),
        }
    }
    let full = short(&format!("ranges_{name}_{}", types::mangle_template_type(&format!("{} {result}", given.join(" ")).replace("crate::cpp::", "").replace("*const", "ptr").replace("*mut", "mut"))));
    Some(Ok(format!("{}({})", stub(&full, &format!("std::ranges::{name}"), Some(body), &given, &result, ctx), said.join(", "))))
}

fn taken(ty: String) -> String {
    if ty.contains("lambda") { "impl Sized".into() } else { ty }
}

/// Functions that go over rows of what the project itself has made: numbers with their bytes turned round, or with half the bits.
fn with_own(name: &str, given: &[String], result: &str, ctx: &Ctx<'_>) -> Option<String> {
    let at = |i: usize| given.get(i).and_then(|t| t.strip_prefix("*const ").or_else(|| t.strip_prefix("*mut ")));
    let of = |class: &str, test: &dyn Fn(&super::places::Method<'_>) -> bool| {
        let id = ctx.known.places.path_class(class)?.node.id;
        ctx.known.places.methods.values().filter(|m| m.class == id && test(m)).map(|m| m.name.clone()).min()
    };
    let does = |class: &str, op: &str| of(class, &|m| m.node.name() == op && m.node.inner().iter().filter(|p| p.kind == "ParmVarDecl").count() == 1);
    let number = |t: &str| super::known::is_plain(t) && !t.starts_with(['*', '[']) && t != "bool";
    // `value` as another type, as C++ does it by itself.
    let turned = |value: &str, from: &str, to: &str| -> Option<String> {
        if from == to {
            return Some(format!("{value}.clone()"));
        }
        let (mut now, mut is) = (value.to_owned(), from.to_owned());
        if !number(from) {
            let gives = |m: &super::places::Method<'_>| types::map_cpp_type(m.node.plain_type().split_once('(').map_or("", |t| t.0), ctx);
            let way = of(from, &|m| m.node.kind == "CXXConversionDecl" && gives(m) == to).or_else(|| of(from, &|m| m.node.kind == "CXXConversionDecl" && number(&gives(m))))?;
            is = plainly(&ctx.known.places.methods.values().find(|m| m.name == way && ctx.known.places.path_class(from).is_some_and(|c| c.node.id == m.class)).map(gives)?, ctx);
            now = format!("(*(&raw const {value}).cast_mut()).{way}()");
        }
        if number(to) { Some(format!("({now} as {to})")) } else { super::class::made_from(&now, &is, to, ctx) }
    };
    let (e, two) = (at(0)?, at(0) == at(1) && !given[0].contains("lambda"));
    let end = if given[0] == *given.get(1)? { "p1".to_owned() } else { format!("(p1 as {})", given[0]) };
    match (name, given.len()) {
        ("copy" | "move", 3) if two && result == given[2] => {
            let one = turned("(*i)", e, at(2)?)?;
            Some(format!("let (mut i, mut to) = (p0, p2); while i != {end} {{ to.write({one}); i = i.wrapping_add(1); to = to.wrapping_add(1); }} to"))
        }
        ("fill", 3) if two && result == "()" => {
            let one = turned("(*p2)", at(2)?, e)?;
            Some(format!("let mut i = p0; while i != {end} {{ i.write({one}); i = i.wrapping_add(1); }}"))
        }
        ("find", 3) if two && at(2) == Some(e) => {
            let same = does(e, "operator==")?;
            Some(format!("let mut i = p0; while i != {end} {{ if (*(&raw const *i).cast_mut()).{same}(p2) {{ break; }} i = i.wrapping_add(1); }} i"))
        }
        ("inner_product", 4) if two && at(2) == Some(e) && given[3] == e && result == e => {
            let (times, plus) = (does(e, "operator*")?, does(e, "operator+")?);
            Some(format!("let (mut a, mut b, mut v) = (p0 as *mut {e}, p2 as *mut {e}, p3); while a.cast_const() != p1.cast_const() {{ let one = (*a).{times}(b); v = v.{plus}(&raw const one); a = a.wrapping_add(1); b = b.wrapping_add(1); }} v").replace("p1.cast_const()", &if given[1].starts_with("*mut") { "p1.cast_const()".to_owned() } else { "p1".to_owned() }))
        }
        _ => None,
    }
}

/// `<16, 0x1021>`: the numbers that a call gives to a template, which its type does not show.
fn said_numbers(callee: N<'_>) -> Option<String> {
    let bytes = std::fs::read(callee.begin.file).ok()?;
    let text = String::from_utf8_lossy(bytes.get(callee.begin.offset..)?.get(..200.min(bytes.len() - callee.begin.offset))?).into_owned();
    let of = text.split_once('<')?.1.split_once(">(")?.0;
    let number = |t: &str| t.strip_prefix("0x").map_or_else(|| t.parse().ok(), |h| u64::from_str_radix(h, 16).ok()).map(|n: u64| n.to_string());
    let all: Vec<String> = of.split(',').map(|t| if matches!(t.trim(), "true" | "false") { Some(t.trim().to_owned()) } else { number(t.trim()) }).collect::<Option<_>>()?;
    Some(format!("<{}>", all.join(", ")))
}

/// A function of a library, by the signature that Clang gives. `call` is None where only its name stands.
pub fn function<'a>(callee: N<'a>, args: &[N<'a>], call: Option<N<'a>>, ctx: &Ctx<'a>) -> Option<String> {
    let target = callee.refers().filter(|r| matches!(r.kind, "FunctionDecl" | "CXXMethodDecl") && ctx.known.places.project && ctx.known.places.value(ctx.known.first(r.id)).is_none() && ctx.known.in_function(*r).is_none())?;
    let (result, params) = crate::compare_cpp::split_fn_signature(target.plain_type())?;
    let mut given: Vec<String> = params.iter().enumerate().filter(|(_, p)| **p != "...").map(|(i, p)| {
        let ty = types::map_held(p, ctx);
        if matches!(target.name(), "make_format_args" | "format" | "format_to" | "print" | "println") && let Some(number) = ctx.known.places.printed.get(types::strip_cv(p.trim_end_matches(['&', ' '])).as_str())
            // An enum is a number here already.
            && !ctx.known.places.enum_numbers.contains_key(ty.trim_start_matches("*const ").trim_start_matches("*mut ")) {
            return format!("*const {}", types::map_cpp_type(number, ctx));
        }
        // Where the function only says a name for the type, the argument says the type itself.
        let ty = match (ty.find(MODULE), args.get(i)) {
            (Some(at), Some(a)) if matches!(&ty[..at], "" | "*const " | "*mut ") && !ty.contains('<') => {
                let is = types::map_cpp_type(&types::strip_cv(a.plain_type().trim_end_matches(['&', ' '])), ctx);
                if super::keys::own_name(&is).is_some_and(|n| n.starts_with("Cpp")) { format!("{}{is}", &ty[..at]) } else { ty }
            }
            // `const Params &`: its own type, and the project has another one of that name.
            (None, Some(a)) if !p.contains("::") && (ty == "_" || ty.trim_start_matches("*const ").trim_start_matches("*mut ").starts_with("crate::cpp::src_")) => {
                let is = types::map_cpp_type(&types::strip_cv(a.plain_type().trim_end_matches(['&', ' '])), ctx);
                let own = ty.trim_start_matches("*const ").trim_start_matches("*mut ");
                if is != own && a.plain_type().contains("::") && !a.cast.contains("DerivedToBase") { format!("{}{is}", &ty[..ty.len() - own.len()]) } else { ty }
            }
            _ => ty,
        };
        // What a lambda takes and gives is known where it stands.
        args.get(i).filter(|_| ty.contains("lambda")).and_then(|a| super::templates::says(*a, ctx)).unwrap_or_else(|| taken(ty))
    }).collect();
    for (p, a) in params.iter().zip(args) {
        same(p, a.plain_type(), ctx);
    }
    if matches!(target.name(), "min" | "max" | "minmax") && let Some(of) = params.first() {
        let of = types::behind(of);
        super::keys::less(of.split_once("initializer_list<").and_then(|t| t.1.strip_suffix('>')).unwrap_or(&of), ctx);
    }
    // These use `<` when nothing else is said.
    if matches!(target.name(), "make_heap" | "push_heap" | "pop_heap" | "sort_heap" | "is_heap" | "sort" | "stable_sort" | "is_sorted" | "min_element" | "max_element" | "lower_bound" | "upper_bound" | "binary_search")
        && let Some(of) = params.first() && params.last().is_some_and(|p| *p == *of || p.contains("std::greater<") || p.contains("std::less<") || p.ends_with('&')) {
        super::keys::less(of, ctx);
    }
    // What stands for `...` has the type that it has in this call.
    given.extend(args.iter().skip(given.len()).map(|a| taken(types::map_cpp_type(a.plain_type(), ctx))));
    // What gives a lambda back is only called for what it does.
    let result = if result.contains("(lambda at ") && target.name() != "async" { "()".to_owned() } else if let Some(call) = call {
        // The call has the type worked out, where the function may only say how to get to it.
        let mark = if matches!(call.category, "lvalue" | "xvalue") { " &" } else { "" };
        types::map_held(&format!("{}{mark}", call.plain_type()), ctx)
    } else {
        types::map_held(result, ctx)
    };
    // `std::begin(table)`
    let result = match given.first().and_then(|g| g.trim_start_matches("*mut ").trim_start_matches("*const ").strip_prefix('[')).and_then(|t| t.rsplit_once(';')) {
        Some((e, _)) if matches!(target.name(), "begin" | "end") && result.ends_with(" _") => result.replace(" _", &format!(" {}", e.trim())),
        _ => result,
    };
    let said = types::mangle_template_type(&format!("{} {result}", given.join(" ")).replace("crate::cpp::", "").replace("*const", "ptr").replace("*mut", "mut"));
    let more = Some(target.name()).filter(|n| *n == "crc").and_then(|_| said_numbers(callee)).unwrap_or_default();
    let of = format!("{}{more}", target.name());
    let name = short(&format!("{}_{said}", super::known::function_name(target.name()) + &more.replace(", ", "_").replace('<', "_").replace('>', "")));
    let body = super::bodies::free(&of, target.plain_type(), &params, &given.iter().map(|g| plainly(g, ctx)).collect::<Vec<_>>(), &plainly(&result, ctx))
        .or_else(|| with_own(target.name(), &given, &result, ctx));
    Some(stub(&name, &format!("{of}: {}", target.plain_type()), body, &given, &result, ctx))
}

/// A method of a type that is not the project's, as a function whose first argument is the object.
pub fn method<'a>(object: (&str, &str, N<'a>), name: &str, args: &[(String, N<'a>)], node: N<'a>, ctx: &mut Ctx<'a>) -> String {
    let (base, ty, of) = object;
    // `_Tp`, where a smart pointer only says the name of its parameter.
    let told = super::known::said(super::expr::bare(of));
    let whole = (ty == format!("{MODULE}::Tp") || ty == format!("{MODULE}::value_type")).then(|| types::map_cpp_type(&types::strip_cv(told.trim_end_matches(['&', '*', ' '])), ctx));
    let ty = whole.as_deref().unwrap_or(ty);
    if super::known::is_plain(ty) && !ty.starts_with(['*', '[']) && name.starts_with("operator ") && args.is_empty() && name.trim_end().ends_with('&') {
        return base.to_owned(); // `operator size_t&` of a number with a type of its own
    }
    if ty == "f32" && name.starts_with("operator ") && name.ends_with("_ordering") {
        return format!("({base})"); // one kind of order from another
    }
    let bare_value = base == "None" || base.starts_with(|c: char| c == '-' || c.is_ascii_digit());
    // A pointer, for C++ may use an object that something else uses too.
    let mut given = vec![format!("*mut {ty}")];
    let mut said = vec![if base == "self" { format!("((&raw const *self).cast_mut() as *mut {ty})") } else if bare_value || super::expr::is_made(of) && super::expr::behind(base).is_none() { format!("(&mut {base} as *mut {ty})") } else { format!("(&raw const {base}).cast_mut()") }];
    let made = super::class::emplaced(ty, name, args, of, ctx);
    for (value, ty) in made.iter().flatten() {
        given.push(ty.clone());
        said.push(value.clone());
    }
    // What the method takes, where Clang says it.
    let takes = node.inner().first().and_then(|c| super::expr::bare(*c).refers()).and_then(|r| crate::compare_cpp::split_fn_signature(r.plain_type())).map(|(_, p)| p).unwrap_or_default();
    for (i, (value, n)) in args.iter().enumerate().skip(made.map_or(0, |_| args.len())) {
        // A text that stands there is no table of letters.
        let ty = if value.starts_with('"') { "&'static str".to_owned() } else { kind_of(*n, ctx) };
        // A number that the method changes.
        if n.category == "lvalue" && super::known::is_plain(&ty) && takes.get(i).is_some_and(|t| t.ends_with('&') && !t.ends_with("&&") && !types::is_fixed(t.trim_end_matches(['&', ' ']))) {
            given.push(format!("*mut {ty}"));
            said.push(format!("(&raw const {value}).cast_mut()"));
            continue;
        }
        if n.category == "xvalue" && !super::known::is_plain(&ty) && !ty.starts_with(['&', '*']) && !ty.contains("lambda") && !super::expr::is_made(*n) {
            given.push(ty);
            said.push(super::class::taken(value, *n));
            continue;
        }
        let lent = n.category == "lvalue" && !super::known::is_plain(&ty) && !ty.starts_with('&');
        // What a lambda takes and gives is known where it stands.
        let says = Some(()).filter(|_| ty.contains("lambda")).and_then(|()| super::templates::says(*n, ctx));
        given.push(says.unwrap_or_else(|| taken(if lent { format!("&{ty}") } else { ty })));
        said.push(if lent { format!("&{value}") } else { value.clone() });
    }
    let lvalue = matches!(node.category, "lvalue" | "xvalue");
    let gives = super::known::said(node);
    let result = if lvalue { types::map_held(&format!("{gives}&"), ctx) } else { types::map_cpp_type(&gives, ctx) };
    let kinds = types::mangle_template_type(&given[1..].iter().map(|g| if g.starts_with('&') && !g.starts_with("&'static") { format!("ref {g}") } else { g.clone() }).collect::<Vec<_>>().join(" ").replace("crate::cpp::", "").replace("*const", "ptr").replace("*mut", "mut"));
    let owner = types::mangle_template_type(&ty.replace(&format!("{MODULE}::"), "").replace("crate::cpp::", ""));
    let body = super::bodies::method(&plainly(ty, ctx), name, &given.iter().map(|g| plainly(g, ctx)).collect::<Vec<_>>(), &plainly(&result, ctx));
    // `flags[3]` of something fixed gives another type than one that can be changed.
    let kept = if name == "operator[]" && !lvalue && result == "bool" { "_kept" } else { "" };
    let name = short(&format!("{}{kept}", format!("{owner}_{}_{kinds}", super::known::function_name(name)).trim_end_matches('_')));
    // Two C++ libraries can give another type here: how fine a clock is, or what stands for one bit.
    // `json.get<std::string>()`: only what it gives tells two of them apart.
    let name = if ty.starts_with(MODULE) && args.is_empty() && matches!(name.rsplit('_').next(), Some("get" | "as")) {
        short(&format!("{name}_{}", types::mangle_template_type(&result.replace("crate::cpp::", "").replace("*const", "ptr").replace("*mut", "mut"))))
    } else { name };
    let name = if owner.starts_with("cpp_own_CppEven") { format!("{name}_{result}") } else { name };
    let name = match super::keys::own_name(result.trim_start_matches("*mut ").trim_start_matches("*const ")) {
        Some("CppTime" | "CppWhen" | "CppBit") => short(&format!("{name}_{}", types::mangle_template_type(&result.replace("crate::cpp::", "").replace("*const", "ptr").replace("*mut", "mut")))),
        _ => name,
    };
    let path = stub(&name, &format!("{owner}::{name}"), body, &given, &result, ctx);
    let call = format!("{path}({})", said.join(", "));
    if lvalue { format!("(*{call})") } else { call }
}

/// The type of an argument, also where the library only calls it its `iterator`.
fn kind_of<'a>(n: N<'a>, ctx: &Ctx<'a>) -> String {
    let ty = types::map_cpp_type(n.plain_type(), ctx);
    if !ty.ends_with('_') || !matches!(ty.as_str(), "_" | "*mut _" | "*const _") {
        return ty;
    }
    let mut at = super::expr::bare(n);
    // `begin() + 2`
    while let ("BinaryOperator", [first, _]) = (at.kind, at.inner()) {
        at = super::expr::bare(first);
    }
    let of = match (at.kind, at.inner()) {
        ("CXXMemberCallExpr", [m]) if matches!(m.name(), "begin" | "end" | "cbegin" | "cend" | "data") => m.inner().first(),
        ("CallExpr", [f, all]) if super::expr::bare(f).refers().is_some_and(|r| matches!(r.name(), "begin" | "end" | "cbegin" | "cend")) => Some(all),
        _ => None,
    };
    let Some(of) = of else { return ty };
    let all = types::map_cpp_type(&types::strip_cv(super::expr::bare(of).plain_type().trim_end_matches(['&', ' '])), ctx);
    match all.strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')).or_else(|| all.strip_prefix('[').and_then(|t| t.rsplit_once(';')).map(|t| t.0.trim())) {
        Some(e) => format!("*{} {e}", if types::is_fixed(super::expr::bare(of).plain_type()) || ty.starts_with("*const") { "const" } else { "mut" }),
        None => ty,
    }
}

/// An object of a library, made from something.
pub fn construct<'a>(ty: &str, given: &[N<'a>], args: &[String], ctx: &Ctx<'a>) -> String {
    if let [one] = args && super::known::is_plain(ty) && !ty.starts_with(['*', '[']) {
        return format!("(({one}) as {ty})");
    }
    // An object that stands somewhere is lent, as in C++.
    let lent = |i: usize| given.get(i).filter(|n| n.category == "lvalue" && ctx.known.places.project).map(|n| types::map_cpp_type(n.plain_type(), ctx))
        .filter(|t| !super::known::is_plain(t) && !t.starts_with(['&', '*', '[', '(']) && !t.contains("dyn ") && !t.contains("lambda") && !args[i].starts_with(['"', '&']) && !args[i].starts_with("(&"));
    let borrowed: Vec<Option<String>> = (0..args.len()).map(lent).collect();
    let args: Vec<String> = args.iter().zip(&borrowed).map(|(a, l)| if l.is_some() { format!("&{a}") } else { a.clone() }).collect();
    // A text that stands there has the type that it is written with.
    let kinds: Vec<String> = args.iter().enumerate().map(|(i, a)| match given.get(i) {
        Some(_) if borrowed[i].is_some() => format!("&{}", borrowed[i].as_deref().unwrap_or_default()),
        Some(n) if a.starts_with('"') || a.starts_with("(&") || a.starts_with("&") => if a.starts_with('"') { "&'static str".into() } else { types::map_held(&format!("{} &", n.plain_type()), ctx) },
        Some(n) => taken(kind_of(n, ctx)),
        None => "impl Sized".into(),
    }).collect();
    // `Vec<[i16; 2]>` is no part of a name.
    let owner = types::mangle_template_type(&ty.replace(&format!("{MODULE}::"), "").replace("crate::cpp::", ""));
    let said = types::mangle_template_type(&kinds.join(" ").replace("crate::cpp::", "").replace("*const", "ptr").replace("*mut", "mut"));
    let name = short(format!("{owner}_new_{said}").trim_end_matches('_'));
    format!("{}({})", stub(&name, &format!("{owner}: made from {}", kinds.join(", ")), super::bodies::made(ty, &kinds), &kinds, ty, ctx), args.join(", "))
}

/// `std::numeric_limits<T>::max()` and its like.
pub fn limit<'a>(callee: N<'a>, ctx: &Ctx<'a>) -> Option<String> {
    let target = callee.refers().filter(|r| r.kind == "CXXMethodDecl" && ctx.known.places.value(r.id).is_none())?;
    let (result, params) = crate::compare_cpp::split_fn_signature(target.plain_type())?;
    let ty = types::map_cpp_type(result, ctx);
    if !params.is_empty() || !super::known::is_plain(&ty) || ty == "bool" || ty.starts_with(['*', '[']) {
        return None;
    }
    let float = ty.starts_with('f');
    Some(match target.name() {
        "max" => format!("{ty}::MAX"),
        "min" if float => format!("{ty}::MIN_POSITIVE"),
        "min" | "lowest" => format!("{ty}::MIN"),
        "infinity" if float => format!("{ty}::INFINITY"),
        "epsilon" if float => format!("{ty}::EPSILON"),
        "quiet_NaN" if float => format!("{ty}::NAN"),
        _ => return None,
    })
}

/// `move`, `forward` and the like only say how a place may be used.
pub fn same_place(callee: N<'_>) -> bool {
    callee.refers().is_some_and(|r| r.kind == "FunctionDecl" && matches!(r.name(), "move" | "forward" | "as_const" | "launder" | "__addressof"))
}

/// Uses the variable that `object` is, or is a part of.
fn names(value: &str, object: &str) -> bool {
    let words = |t: &str| -> Vec<String> { t.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).map(str::to_owned).collect() };
    words(object).first().is_some_and(|first| words(value).contains(first))
}

/// What the usual containers and pointers do, in Rust's own words. `fixed` is a `const` object.
pub fn idiom(object: &str, fixed: bool, ty: &str, name: &str, args: &[String], ctx: &Ctx<'_>) -> Option<String> {
    let pointer = ty.starts_with('*') && !types::is_span(ty);
    let (list, array, text) = (ty.starts_with("Vec<"), ty.starts_with('['), ty == "String");
    let borrow = if fixed { "as_ref" } else { "as_mut" };
    let raw = if fixed { "const" } else { "mut" };
    let smart = types::smart(ty).is_some();
    let first = args.first();
    let (span, atomic, order) = (types::is_span(ty), super::keys::atomic(ty), "std::sync::atomic::Ordering::SeqCst");
    // A span can be `const` itself and still change what it shows.
    let data = || format!("({object} as {})", ty.replacen('[', "", 1).trim_end_matches(']').to_owned() + &"]".repeat(ty.len() - ty.trim_end_matches(']').len() - usize::from(span)));
    let part = |from: &str, n: &str| format!("std::ptr::slice_from_raw_parts{}({}.wrapping_add(({from}) as usize), ({n}) as usize)", if ty.starts_with("*mut") { "_mut" } else { "" }, data());
    let place = super::keys::place(ty).is_some();
    let done = match (name, first) {
        // The pattern of a text as a `string_view`.
        (_, None) if ty == "&'static str" && name.starts_with("operator ") && name.contains("basic_string_view") => object.to_owned(),
        ("operator*", None) if place => format!("(*{object}.get())"),
        ("operator->", None) if place => format!("{object}.get()"),
        ("operator++" | "operator--", _) if place => {
            let to = if name == "operator++" { "next" } else { "prev" };
            if first.is_none() && object.ends_with(')') && !object.starts_with("(*") {
                return Some(format!("{object}.{to}()")); // `--list.end()`: nobody keeps it
            }
            if first.is_some() { format!("{{ let __old = {object}; {object} = __old.{to}(); __old }}") } else { format!("{{ {object} = {object}.{to}(); {object} }}") }
        }
        ("operator==", Some(o)) if place => format!("({object} == {o})"),
        ("operator!=", Some(o)) if place => format!("({object} != {o})"),
        ("operator+", Some(n)) if place => format!("{object}.by(({n}) as i64)"),
        ("operator+=", Some(n)) if place => format!("{{ {object} = {object}.by(({n}) as i64); {object} }}"),
        ("operator-=", Some(n)) if place => format!("{{ {object} = {object}.by(-(({n}) as i64)); {object} }}"),
        ("size" | "length", None) if list || array || text || ty == "&'static str" || span => format!("({object}.len() as u64)"),
        ("empty", None) if list || text || ty == "&'static str" => format!("{object}.is_empty()"),
        ("empty", None) if span => format!("({object}.len() == 0)"),
        ("size_bytes", None) if span => format!("(std::mem::size_of_val(&*{object}) as u64)"),
        ("data" | "begin", None) if span => data(),
        ("end", None) if span => format!("{}.wrapping_add({object}.len())", data()),
        ("operator[]", Some(i)) if span => format!("(*{object})[({i}) as usize]"),
        ("front", None) if span => format!("(*{object})[0]"),
        ("back", None) if span => format!("(*{object})[{object}.len() - 1]"),
        ("first", Some(n)) if span => part("0", n),
        ("last", Some(n)) if span => part(&format!("{object}.len() - ({n}) as usize"), n),
        ("subspan", Some(from)) if span => match args.get(1).map(String::as_str) {
            None => part(from, &format!("{object}.len() - ({from}) as usize")),
            Some(n) if n == "u64::MAX" => part(from, &format!("{object}.len() - ({from}) as usize")),
            Some(n) => part(from, n),
        },
        ("load", _) if atomic => format!("{object}.load({order})"),
        ("store", Some(v)) if atomic => format!("{object}.store({v}, {order})"),
        ("exchange", Some(v)) if atomic => format!("{object}.swap({v}, {order})"),
        ("operator=", Some(v)) if atomic => format!("{{ let __v = {v}; {object}.store(__v, {order}); __v }}"),
        ("fetch_add" | "fetch_sub" | "fetch_or" | "fetch_and" | "fetch_xor", Some(v)) if atomic => format!("{object}.{name}({v}, {order})"),
        ("operator++", Some(_)) if atomic => format!("{object}.fetch_add(1, {order})"),
        ("operator--", Some(_)) if atomic => format!("{object}.fetch_sub(1, {order})"),
        ("operator++", None) if atomic => format!("{object}.fetch_add(1, {order}).wrapping_add(1)"),
        ("operator--", None) if atomic => format!("{object}.fetch_sub(1, {order}).wrapping_sub(1)"),
        ("operator+=", Some(v)) if atomic => format!("{{ let __v = {v}; {object}.fetch_add(__v, {order}).wrapping_add(__v) }}"),
        ("operator-=", Some(v)) if atomic => format!("{{ let __v = {v}; {object}.fetch_sub(__v, {order}).wrapping_sub(__v) }}"),
        ("compare_exchange_strong" | "compare_exchange_weak", Some(old)) if atomic && args.len() > 1 => format!("match {object}.compare_exchange({old}, {}, {order}, {order}) {{ Ok(_) => true, Err(__v) => {{ {old} = __v; false }} }}", args[1]),
        (_, None) if atomic && name.starts_with("operator ") => format!("{object}.load({order})"),
        ("operator+=" | "append", Some(v)) if text && args.len() == 1 && v.starts_with("(b\"") => return None,
        ("push_back" | "operator+=", Some(v)) if text && v.ends_with("as i8)") => format!("unsafe {{ {object}.as_mut_vec().push(({v}) as u8) }}"),
        ("clear", None) if list || text => format!("{object}.clear()"),
        ("data", None) if list || array => format!("{object}.{}()", if fixed { "as_ptr" } else { "as_mut_ptr" }),
        ("data" | "begin" | "cbegin", None) if ty == "&'static str" => format!("{object}.as_ptr().cast::<i8>()"),
        ("end" | "cend", None) if ty == "&'static str" => format!("{object}.as_ptr().cast::<i8>().wrapping_add({object}.len())"),
        ("data" | "begin" | "cbegin" | "c_str", None) if text => format!("{}(&{object}){}", ctx.own("cpp_letters"), if fixed || name == "c_str" || name == "cbegin" { "" } else { ".cast_mut()" }),
        ("end" | "cend", None) if text => format!("{}(&{object}){}.wrapping_add({object}.len())", ctx.own("cpp_letters"), if fixed || name == "cend" { "" } else { ".cast_mut()" }),
        ("begin" | "cbegin", None) if list || array => format!("{object}.{}()", if fixed || name == "cbegin" { "as_ptr" } else { "as_mut_ptr" }),
        ("end" | "cend", None) if list || array => {
            let get = if fixed || name == "cend" { "as_ptr" } else { "as_mut_ptr" };
            format!("{object}.{get}().wrapping_add({object}.len())")
        }
        ("operator*", None) if pointer => format!("(*{object})"),
        ("operator->", None) if pointer => object.to_owned(),
        ("operator++", None) if pointer => format!("{{ {object} = {object}.wrapping_add(1); {object} }}"),
        ("operator--", None) if pointer => format!("{{ {object} = {object}.wrapping_sub(1); {object} }}"),
        ("operator++", Some(_)) if pointer => format!("{{ let __old = {object}; {object} = __old.wrapping_add(1); __old }}"),
        ("operator--", Some(_)) if pointer => format!("{{ let __old = {object}; {object} = __old.wrapping_sub(1); __old }}"),
        ("operator+", Some(n)) if pointer => format!("{object}.wrapping_offset(({n}) as isize)"),
        ("operator+=", Some(n)) if pointer => format!("{{ {object} = {object}.wrapping_offset(({n}) as isize); {object} }}"),
        ("operator[]", Some(n)) if pointer => format!("(*{object}.wrapping_offset(({n}) as isize))"),
        ("operator==", Some(o)) if pointer => format!("({object} == {o})"),
        ("operator!=", Some(o)) if pointer => format!("({object} != {o})"),
        ("push_back", Some(v)) if list && (v.contains("self") || names(v, object)) => format!("{{ let __v = ({v}).clone(); {object}.push(__v) }}"),
        ("push_back", Some(v)) if list => format!("{object}.push(({v}).clone())"),
        ("pop_back", None) if list => format!("{{ {object}.pop(); }}"),
        ("reserve", Some(n)) if list => format!("{object}.reserve(({n}) as usize)"),
        ("resize", Some(n)) if list && args.len() == 1 => format!("{object}.resize_with(({n}) as usize, Default::default)"),
        ("resize", Some(n)) if list && args.len() == 2 => format!("{object}.resize(({n}) as usize, ({}).clone())", args[1]),
        ("fill", Some(v)) if array && v.starts_with("std::ptr::null") => format!("{object}.fill({v})"),
        ("fill", Some(v)) if array => {
            let of = ty.strip_prefix('[').and_then(|t| t.rsplit_once(';')).map_or("_", |t| t.0);
            let v = if v == "Default::default()" { v.clone() } else if super::known::is_plain(of) && !of.starts_with(['*', '[']) { format!("({v}) as {of}") } else { format!("({v}).clone()") };
            format!("{object}.fill({{ let __v: {of} = {v}; __v }})")
        }
        ("back" | "front", None) if list || array => {
            let end = if name == "back" { "last" } else { "first" };
            format!("(*{object}.{end}{}().unwrap())", if fixed { "" } else { "_mut" })
        }
        ("operator[]" | "at", Some(i)) if list || array => format!("{object}[({i}) as usize]"),
        ("has_value" | "operator bool", None) if ty.starts_with("Option<") => format!("{object}.is_some()"),
        ("value_or", Some(v)) if ty.starts_with("Option<") => {
            let of = ty.strip_prefix("Option<").and_then(|t| t.strip_suffix('>')).unwrap_or_default();
            let v = if super::known::is_plain(of) && !of.starts_with('[') { format!("({v}) as {of}") } else if of == "String" && v.starts_with("(b\"") { return None } else { format!("({v}).clone()") };
            format!("{object}.clone().unwrap_or({v})")
        }
        ("reset", None) if ty.starts_with("Option<") => format!("{{ {object} = None; }}"),
        ("operator=", Some(v)) if ty.starts_with("Option<") && v == "None" => format!("{object} = None"),
        ("get" | "operator->", None) if smart => format!("{object}.get()"),
        ("operator*", None) if smart => format!("(*{object}.get())"),
        ("operator bool", None) if smart => format!("(!{object}.get().is_null())"),
        ("release" | "use_count" | "lock" | "expired", None) if smart => format!("{object}.{name}()"),
        ("reset", None) if smart => format!("{{ {object} = Default::default(); }}"),
        ("reset", Some(v)) if smart => format!("{{ {object} = <{ty}>::from_raw({v}); }}"),
        ("swap", Some(v)) if smart => format!("std::mem::swap(&mut {object}, &mut {v})"),
        ("get", None) if list => if fixed { format!("{object}.as_ptr().cast_mut()") } else { format!("{object}.as_mut_ptr()") },
        ("reset", None) if list => format!("{object}.clear()"),
        ("operator bool", None) if list => format!("(!{object}.is_empty())"),
        ("operator*" | "value", None) if ty.starts_with("Option<") => format!("(*{object}.{borrow}().unwrap())"),
        ("operator->", None) if ty.starts_with("Option<") => format!("(&raw {raw} *{object}.{borrow}().unwrap())"),
        _ => return None,
    };
    Some(done)
}

/// A variable or constant of a library.
/// A long table of bytes that a header of a library brings along, read from there: Clang's listing leaves long tables out.
fn table_of_bytes(decl: N<'_>) -> Option<Vec<u8>> {
    if !decl.plain_type().trim_start_matches("const ").starts_with("unsigned char[") {
        return None;
    }
    let all = std::fs::read(decl.begin.file).ok()?;
    let from = all.get(decl.begin.offset..)?;
    let open = from.iter().take(400).position(|b| *b == b'{')?;
    let end = open + from[open..].iter().position(|b| *b == b'}')?;
    std::str::from_utf8(&from[open + 1..end]).ok()?.split(',').map(str::trim).filter(|w| !w.is_empty()).map(|w| match w.strip_prefix("0x").or_else(|| w.strip_prefix("0X")) {
        Some(hex) => u8::from_str_radix(hex, 16).ok(),
        None => w.parse().ok().filter(|_| w == "0" || !w.starts_with('0')),
    }).collect()
}

pub fn value<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Option<String> {
    let target = node.refers().filter(|r| matches!(r.kind, "EnumConstantDecl" | "VarDecl" | "VarTemplateSpecializationDecl"))?;
    let (project, own) = (ctx.known.places.project, ctx.known.places.own.contains(target.id));
    if target.name().is_empty() || (own && project) {
        return None;
    }
    match target.name() {
        "npos" | "dynamic_extent" => return Some("u64::MAX".into()),
        "nullopt" => return Some("None".into()),
        "none" if target.plain_type().ends_with("nullopt_t") => return Some("None".into()),
        name if target.plain_type().ends_with("_ordering") => match name {
            "less" => return Some("-1f32".into()),
            "equal" | "equivalent" => return Some("0f32".into()),
            "greater" => return Some("1f32".into()),
            "unordered" => return Some("f32::NAN".into()),
            _ => {}
        },
        _ if !project => return None,
        _ => {}
    }
    let mut ty = types::map_cpp_type(target.plain_type().trim_end_matches(['&', ' ']), ctx);
    // A library says its own types without its name.
    if let Some(short) = ty.strip_prefix(MODULE).and_then(|t| t.strip_prefix("::")) && ctx.known.places.foreign.contains(&format!("CryptoPP::{short}")) && let Some(own) = super::crypto::class(short, ctx) {
        ty = own;
    }
    // The library only calls it by its last name there.
    if ty.starts_with(MODULE) && !target.plain_type().contains("::") && let is = types::map_cpp_type(&types::strip_cv(node.plain_type().trim_end_matches(['&', ' '])), ctx) && is.starts_with(MODULE) {
        ty = is;
    }
    if let Some(v) = ctx.known.places.sure.get(target.id) && super::known::is_plain(&ty) {
        return Some(match (ty.as_str(), *v) { ("bool", "true" | "false") => (*v).to_owned(), ("bool", v) => (v != "0").to_string(), (_, "true") => format!("(1 as {ty})"), (_, "false") => format!("(0 as {ty})"), (_, v) => format!("({v} as {ty})") });
    }
    if let Some(n) = ctx.known.places.numbers_of.get(target.id) {
        // An enum of a library, of which only this one is known.
        if target.kind == "EnumConstantDecl" && let Some(name) = ty.strip_prefix(MODULE).and_then(|t| t.strip_prefix("::")).filter(|t| !t.contains([':', '<'])) {
            ctx.known.needs.borrow_mut().insert(name.to_owned(), format!("/// `{}`\npub type {name} = i32;", target.plain_type()));
        }
        return Some(if i32::try_from(*n).is_ok() { format!("({n} as {ty})") } else { format!("({n}_i128 as {ty})") });
    }
    if let Some(all) = ctx.known.places.outside.get(target.id).and_then(|d| table_of_bytes(*d)) && ty == format!("[u8; {}]", all.len()) {
        let name = short(&format!("{}_u8_{}", target.name(), all.len()));
        let text: String = all.iter().map(|b| std::ascii::escape_default(*b).to_string()).collect();
        note(ctx, &name, format!("/// `{}`\npub static {name}: CppGlobal<{ty}> = CppGlobal::new(|| *b\"{text}\");", target.plain_type()));
        return Some(format!("(*{MODULE}::{name}.at())"));
    }
    if let Some(known) = ctx.known.places.outside.get(target.id).copied() && !ty.contains(MODULE) && !ty.contains("Vec<")
        && let Ok(value) = super::global_value(known, &types::map_held(known.plain_type(), ctx), None, ctx) && value.len() < 1 << 24 {
        let ty = types::map_held(known.plain_type(), ctx);
        let name = short(&format!("{}_{:08x}", target.name(), sum(&format!("{ty}{value}")) as u32));
        note(ctx, &name, format!("/// `{}`\npub static {name}: CppGlobal<{ty}> = CppGlobal::new(|| {value});", target.plain_type()));
        return Some(format!("(*{MODULE}::{name}.at())"));
    }
    // Many have a `value`.
    let name = short(&format!("{}_{}", target.name(), types::mangle_template_type(&ty.replace("crate::cpp::", "").replace("*const", "ptr").replace("*mut", "mut"))));
    let value = super::crypto::value(target.name(), &ty).map_or_else(|| format!("unimplemented!(\"{name}\")"), str::to_owned);
    note(ctx, &name, format!("/// `{}`\npub static {name}: CppGlobal<{ty}> = CppGlobal::new(|| {value});", target.plain_type()));
    Some(format!("(*{MODULE}::{name}.at())"))
}
