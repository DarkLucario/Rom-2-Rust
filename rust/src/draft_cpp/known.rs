//! What a use does not say itself: default arguments, default member values, the names given to
//! unnamed members, and what `offsetof` was asked. It is collected once from the whole unit.
use super::{Ctx, expr, places::Places, types};
use crate::ast::N;
use crate::types::{ident, plain_name};
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

/// How a field is reached in Rust.
pub struct Field<'a> {
    pub name: String,
    /// Its type, as Clang says it.
    pub said: &'a str,
    pub in_union: bool,
    /// Not a plain number or pointer, so a union keeps it in `ManuallyDrop`.
    pub wrapped: bool,
    /// A reference in C++, a pointer here.
    pub held: bool,
}

/// The type of something. For `for (auto& p : map)` and `it->second` Clang only says `value_type &`:
/// what that is stands in the type of the iterator, or of what the variable is made from.
pub fn said<'a>(node: N<'a>) -> std::borrow::Cow<'a, str> {
    let node = if matches!(node.kind, "VarDecl" | "DecompositionDecl") { node } else { expr::bare(node) };
    let ty = node.plain_type();
    // `const Buffer &` for `const auto&`: several classes can have that name, and what it is made from says which one it is.
    if node.kind == "VarDecl" && let Some(short) = ty.strip_suffix('&').map(|t| t.trim_end().trim_start_matches("const ")).filter(|t| !t.is_empty() && t.chars().all(|c| c.is_alphanumeric() || c == '_'))
        && let Some(is) = node.inner().iter().find(|k| !k.kind.ends_with("Attr")).map(|i| i.plain_type().trim_end_matches(['&', ' ']).trim_start_matches("const "))
        && is.strip_suffix(short).is_some_and(|s| s.ends_with("::")) {
        return ty.replacen(short, is, 1).into();
    }
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | ':'));
    let Some((at, name)) = ["value_type", "element_type", "mapped_type", "_Tp"].into_iter().find_map(|name| ty.find(name).map(|at| (at, name)))
        .filter(|(at, name)| !word(ty[..*at].chars().next_back()) && !word(ty[at + name.len()..].chars().next())) else { return ty.into() };
    let is = match node.kind {
        "VarDecl" | "DecompositionDecl" => node.inner().iter().find(|k| !k.kind.ends_with("Attr") && k.kind != "BindingDecl").map(|init| types::strip_cv(init.plain_type().trim_end_matches(['&', ' ']))).filter(|t| !t.contains(name)),
        "CXXOperatorCallExpr" | "CXXMemberCallExpr" => {
            let object = if node.kind == "CXXMemberCallExpr" { node.inner().first().and_then(|m| m.inner().first()) } else { node.inner().get(1) };
            object.and_then(|o| {
                let of = o.plain_type();
                if name == "mapped_type" {
                    let args = of.split_once('<')?.1.trim_end_matches(['&', ' ']).trim_end_matches(" const").strip_suffix('>')?;
                    return types::split_top(args, ",").get(1).map(|t| t.trim().to_owned());
                }
                if matches!(name, "element_type" | "_Tp") {
                    // A pointer of the library, whose first argument it is.
                    let (_, args) = of.split_once('<')?;
                    return types::split_top(args.trim_end_matches(['&', ' ', '*']).trim_end_matches(" const").strip_suffix('>')?, ",").first().map(|t| t.trim().to_owned());
                }
                let rest = &of[of.find("imple_types<")? + "imple_types<".len()..];
                let mut depth = 1;
                let end = rest.find(|c| { match c { '<' => depth += 1, '>' => depth -= 1, _ => {} } depth == 0 })?;
                Some(rest[..end].trim().to_owned())
            })
        }
        _ => None,
    };
    match is {
        // `const value_type` is `T *const` when it is a pointer.
        Some(is) if is.trim_end_matches("const").ends_with('*') && ty[..at].trim() == "const" => format!("{}const{}", is.trim_end_matches("const"), &ty[at + name.len()..]).into(),
        Some(is) => format!("{}{is}{}", &ty[..at], &ty[at + name.len()..]).into(),
        None => ty.into(),
    }
}

/// The function that a call names.
pub fn callee<'a>(node: N<'a>) -> Option<&'a str> {
    let node = expr::bare(node);
    node.refers().map(|r| r.id).or(Some(node.decl_id)).filter(|id| !id.is_empty())
}

type Macro = (Vec<String>, String);

#[derive(Default)]
pub struct Known<'a> {
    /// The value of a parameter, under the first declaration of its function.
    defaults: HashMap<(&'a str, usize), N<'a>>,
    /// A declaration and the one before it.
    pub before: HashMap<&'a str, &'a str>,
    /// Short name -> full name and record.
    records: HashMap<String, Vec<(String, N<'a>)>>,
    pub fields: HashMap<&'a str, Field<'a>>,
    pub places: Places<'a>,
    /// What is used of libraries.
    pub needs: std::cell::RefCell<super::library::Needs>,
    files: BTreeSet<&'a str>,
    macros: OnceCell<HashMap<String, Option<Macro>>>,
    /// Classes whose objects have to be made where they will stand. See `placed`.
    placed: std::cell::RefCell<HashMap<String, bool>>,
}

/// True for a class whose objects can know their own address, or that of a part: they hold pointers, or a table of
/// virtual methods. Only what the class itself says counts, which is the same in every file that makes one.
pub fn placed<'a>(ty: &str, ctx: &Ctx<'a>) -> bool {
    let ty = types::strip_cv(ty);
    if ty.ends_with(['*', '&', ']']) || ty.starts_with("std::") {
        return false;
    }
    ctx.known.records(&ty).first().is_some_and(|r| placed_record(r, ctx))
}

pub fn placed_record<'a>(record: N<'a>, ctx: &Ctx<'a>) -> bool {
    if record.tag == "union" || ctx.known.places.class(record.id).is_none() {
        return false;
    }
    if let Some(is) = ctx.known.placed.borrow().get(record.id) {
        return *is;
    }
    ctx.known.placed.borrow_mut().insert(record.id.to_owned(), false);
    // What C++ itself never moves. The threads of an object know where it stands.
    let still = ["std::mutex", "std::recursive_mutex", "std::shared_mutex", "std::timed_mutex", "std::condition_variable", "std::atomic", "std::thread", "std::jthread", "std::once_flag"];
    let holds = |t: &str| t.contains(['*', '&']) || t.contains("_ptr<") || t.contains("function<") || still.iter().any(|s| t.contains(s));
    let is = super::dispatch::dynamic(record, ctx)
        || record.bases().iter().any(|b| ctx.known.base(record, b.plain_type()).is_some_and(|b| placed_record(b, ctx)))
        || fields_of(record).iter().any(|(_, f)| holds(f.plain_type()) || placed(f.plain_type(), ctx));
    ctx.known.placed.borrow_mut().insert(record.id.to_owned(), is);
    is
}

pub fn is_plain(ty: &str) -> bool {
    if let Some(elem) = ty.strip_prefix('[').and_then(|t| t.rsplit_once(';')) {
        return is_plain(elem.0);
    }
    ty.starts_with("*const ") || ty.starts_with("*mut ")
        || matches!(ty, "bool" | "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "isize" | "usize" | "f32" | "f64")
}

pub fn unnamed_record(n: N<'_>) -> String {
    let file = n.loc.file.rsplit(['/', '\\']).next().unwrap_or("");
    plain_name(&format!("Anon_{file}_{}_{}", n.loc.line, n.loc.col.unwrap_or(0)))
}

/// The fields as the Rust struct has them. An unnamed struct or union in it becomes a field of its own.
pub fn fields_of<'a>(record: N<'a>) -> Vec<(String, N<'a>)> {
    let mut unnamed = 0;
    record.inner().iter().filter(|k| k.kind == "FieldDecl").filter_map(|k| {
        if !k.name().is_empty() {
            return Some((ident(k.name()), *k));
        }
        if !k.is_implicit {
            return None; // only space between bit fields
        }
        unnamed += 1;
        Some((format!("anon_{}", unnamed - 1), *k))
    }).collect()
}

/// The value that the class itself gives a field.
pub fn own_value<'a>(field: N<'a>) -> Option<N<'a>> {
    field.inner().iter().rev().copied().find(|k| field.init && !k.kind.ends_with("Attr") && !k.kind.ends_with("Comment"))
}

/// `a::B<int>::C` -> `a::B::C`
fn without_arguments(raw: &str) -> String {
    let (mut out, mut depth) = (String::new(), 0);
    for c in raw.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

impl<'a> Known<'a> {
    pub fn read(root: N<'a>, ctx: &Ctx<'a>) -> Self {
        let mut known = Self::default();
        let mut todo: Vec<(N<'a>, Rc<str>)> = vec![(root, "".into())];
        while let Some((n, scope)) = todo.pop() {
            let mut below = scope.clone();
            if n.kind.ends_with("Decl") && !n.loc.file.is_empty() {
                known.files.insert(n.loc.file);
            }
            match n.kind {
                "FunctionDecl" | "CXXMethodDecl" | "CXXConstructorDecl" if !n.id.is_empty() && !n.previous.is_empty() => {
                    known.before.insert(n.id, n.previous);
                }
                "NamespaceDecl" if !n.name().is_empty() => below = format!("{scope}{}::", n.name()).into(),
                "CXXRecordDecl" | "RecordDecl" | "ClassTemplateSpecializationDecl" if n.complete => {
                    let name = if n.name().is_empty() { unnamed_record(n) } else { n.name().to_owned() };
                    let full = format!("{scope}{name}");
                    below = format!("{full}::").into();
                    known.records.entry(name).or_default().push((full, n));
                    for (name, f) in fields_of(n) {
                        let in_union = n.tag == "union";
                        let wrapped = in_union && !is_plain(&types::map_held(f.plain_type(), ctx));
                        let held = types::held(f.plain_type()).is_some();
                        known.fields.insert(f.id, Field { name, said: f.plain_type(), in_union, wrapped, held });
                    }
                }
                _ => {}
            }
            todo.extend(n.kids.iter().map(|k| (*k, below.clone())));
        }
        // `typedef struct { … } Name;`: in C the struct itself has no name at all, not even for Clang.
        let nameless: HashMap<&str, (String, N<'a>)> = known.records.values().flatten().filter(|r| r.1.name().is_empty()).map(|r| (r.1.id, (r.0.rsplit_once("::").map_or(String::new(), |s| format!("{}::", s.0)), r.1))).collect();
        for n in crate::ast::walk(root).filter(|n| n.kind == "TypedefDecl" && !n.is_implicit) {
            let of = crate::ast::walk(n).flat_map(|t| t.part("ownedTagDecl").iter().chain(t.part("decl"))).find_map(|d| nameless.get(d.id));
            // A pointer to such a struct is something else than the struct.
            if let Some((scope, record)) = of.filter(|_| !n.plain_type().contains(['*', '[', '('])) && !known.records.contains_key(n.name()) {
                known.records.insert(n.name().to_owned(), vec![(format!("{scope}{}", n.name()), *record)]);
            }
        }
        for n in crate::ast::walk(root) {
            if n.id.is_empty() || !matches!(n.kind, "FunctionDecl" | "CXXMethodDecl" | "CXXConstructorDecl") {
                continue;
            }
            let first = known.first(n.id);
            for (i, p) in n.inner().iter().filter(|p| p.kind == "ParmVarDecl").enumerate() {
                if p.init && let Some(value) = p.inner().iter().find(|k| !k.kind.ends_with("Attr")) {
                    known.defaults.insert((first, i), *value);
                }
            }
        }
        known
    }

    pub fn first<'i>(&self, id: &'i str) -> &'i str where 'a: 'i {
        let mut at = id;
        for _ in 0..1000 {
            match self.before.get(at) { Some(b) => at = b, None => break }
        }
        at
    }

    /// The class that `class` is made of, as it says it.
    pub fn base(&self, class: N<'a>, said: &str) -> Option<N<'a>> {
        let scope = self.places.class(class.id).map(|c| format!("{}::", c.full)).unwrap_or_default();
        // A class of another library can have the same name as its base, but is never its own base.
        said.contains('<').then(|| self.places.record(said, &scope)).flatten().filter(|b| b.id != class.id)
            .or_else(|| self.records(said).into_iter().find(|b| b.id != class.id))
    }

    /// The class of a method of the project when that class stands in a function.
    pub fn in_function(&self, m: N<'a>) -> Option<N<'a>> {
        let own = m.kind == "CXXMethodDecl" && self.places.own.contains(m.id) && self.places.value(self.first(m.id)).or_else(|| self.places.value(m.id)).is_none();
        if !own {
            return None;
        }
        self.owner(m.id).filter(|c| !c.name().is_empty() && self.places.class(c.id).is_none())
    }

    /// The class that a field or a method stands in.
    pub fn owner(&self, id: &str) -> Option<N<'a>> {
        self.records.values().flatten().map(|r| r.1).find(|r| r.inner().iter().any(|m| m.id == id))
    }

    /// The records that a type can mean: those with the full name if there are any.
    pub fn records(&self, ty: &str) -> Vec<N<'a>> {
        // Every version of a template is its own.
        if ty.contains('<') && let Some(version) = self.places.record(ty, "") {
            return vec![version];
        }
        let full = types::unnamed_type(ty).unwrap_or_else(|| without_arguments(&types::strip_cv(ty)));
        let full = full.trim().trim_start_matches("::");
        let short = full.rsplit("::").next().unwrap_or(full);
        let all = self.records.get(short).map_or(&[][..], |v| v);
        let exact: Vec<_> = all.iter().filter(|r| r.0 == full).map(|r| r.1).collect();
        // `struct Outer::Inner { … };` stands outside of `Outer`, which only has its name.
        if full.contains("::") && !exact.iter().any(|r| r.complete) && let Some(record) = self.places.record(full, "").filter(|r| r.complete) {
            return vec![record];
        }
        if !exact.is_empty() {
            return exact;
        }
        let end = format!("::{full}");
        all.iter().filter(|r| r.0.ends_with(&end)).map(|r| r.1).collect()
    }

    /// `#define name(a, b) text` of the project's files. None when two of them differ.
    fn macro_named(&self, name: &str) -> Option<&Macro> {
        self.macros.get_or_init(|| {
            let mut all: HashMap<String, Option<Macro>> = HashMap::new();
            for file in &self.files {
                let Ok(text) = std::fs::read(file) else { continue };
                let text = String::from_utf8_lossy(&text).replace("\r\n", "\n").replace("\\\n", " ");
                for line in text.lines() {
                    let Some(rest) = line.trim_start().strip_prefix('#').and_then(|l| l.trim_start().strip_prefix("define ")) else { continue };
                    let Some((name, rest)) = rest.trim_start().split_once('(') else { continue };
                    let Some((params, body)) = rest.split_once(')') else { continue };
                    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let found = (params.split(',').map(|p| p.trim().to_owned()).collect(), body.trim().to_owned());
                    all.entry(name.to_owned()).and_modify(|m| if m.as_ref() != Some(&found) { *m = None }).or_insert(Some(found));
                }
            }
            all
        }).get(name)?.as_ref()
    }
}

/// `name(one, two) rest` -> name and its arguments
fn call_parts(text: &str) -> Option<(&str, Vec<&str>)> {
    let (name, rest) = text.split_once('(')?;
    let (mut depth, mut from, mut args) = (0, 0, Vec::new());
    for (i, c) in rest.char_indices() {
        match c {
            ')' if depth == 0 => {
                args.push(rest[from..i].trim());
                return Some((name.trim(), args));
            }
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' => depth -= 1,
            ',' if depth == 0 => {
                args.push(rest[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
    }
    None
}

fn replace_word(text: &str, word: &str, by: &str) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let (mut out, mut rest) = (String::new(), text);
    while let Some(at) = rest.find(word) {
        let (head, tail) = (&rest[..at], &rest[at + word.len()..]);
        out.push_str(head);
        let whole = !out.ends_with(is_word) && !tail.starts_with(is_word);
        out.push_str(if whole { by } else { word });
        rest = tail;
    }
    out + rest
}

/// What the one `offsetof` is given that `call` comes to, through as many macros as it takes.
fn asked_offset(call: &str, ctx: &Ctx<'_>, deep: usize) -> Result<Vec<String>, String> {
    let (name, args) = call_parts(call).ok_or("offsetof: cannot be read")?;
    if matches!(name, "offsetof" | "__builtin_offsetof") {
        return Ok(args.iter().map(|a| a.to_string()).collect());
    }
    let unclear = || format!("offsetof: written by the macro {name}");
    // Where each name stands that is followed by `(`.
    let calls = |text: &str| -> Vec<String> {
        let part = |c: char| c.is_alphanumeric() || c == '_';
        text.match_indices('(').filter_map(|(at, _)| {
            let from = text[..at].char_indices().rev().take_while(|(_, c)| part(*c)).last()?.0;
            Some(text[from..].to_owned())
        }).collect()
    };
    let only = |text: &str| {
        let mut found: Vec<Vec<String>> = calls(text).iter().filter(|c| c.starts_with("offsetof(") || c.starts_with("__builtin_offsetof(") || deep > 0 && c.split('(').next().is_some_and(|n| ctx.known.macro_named(n).is_some()))
            .filter_map(|c| asked_offset(c, ctx, deep.saturating_sub(1)).ok()).collect();
        found.dedup();
        (found.len() == 1).then(|| found.remove(0))
    };
    // Given to the macro, as in `LOG("{}", offsetof(A, b))`.
    let given = args.join(", ");
    if given.contains("offsetof(") {
        return only(&given).ok_or_else(unclear);
    }
    let (params, body) = ctx.known.macro_named(name).ok_or_else(unclear)?;
    if params.len() != args.len() {
        return Err(unclear());
    }
    let mut body = body.clone();
    for (p, a) in params.iter().zip(&args) {
        body = replace_word(&body, p, a);
    }
    only(&body).ok_or_else(unclear)
}

/// Clang's listing has only the type of an `offsetof`, so what it asks is read from the source.
/// One offset for each step: a field of a union may be wrapped, and Rust does not look through that.
pub fn offset_of<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let bytes = std::fs::read(node.begin.file).map_err(|_| "offsetof: its source file is missing")?;
    let from = bytes.get(node.begin.offset..).ok_or("offsetof: not in its source file")?;
    let text = String::from_utf8_lossy(&from[..from.len().min(4000)]).into_owned();
    let written = asked_offset(&text, ctx, 8)?;
    let [ty, path] = written.as_slice() else { return Err("offsetof: cannot be read".into()) };
    // `using T = Settings;` in the function that asks.
    let here = ctx.local_names.get(ty.trim()).cloned();
    let (mut ty, mut sum) = (here.unwrap_or_else(|| ty.clone()), Vec::new());
    for step in path.split('.') {
        let (field, index) = match step.trim().split_once('[') {
            Some((f, i)) => (f, Some(i.trim_end_matches(']').trim().parse::<usize>().map_err(|_| "offsetof: index is not a number")?)),
            None => (step.trim(), None),
        };
        ty = descend(&ty, field, &mut sum, ctx)?;
        if let Some(i) = index {
            let array = types::map_cpp_type(&ty, ctx);
            let elem = array.strip_prefix('[').and_then(|a| a.rsplit_once(';')).ok_or("offsetof: index into something else than an array")?.0;
            sum.push(format!("{i} * std::mem::size_of::<{elem}>()"));
            ty = "".into();
        }
    }
    Ok(format!("(({}) as u64)", sum.join(" + ")))
}

/// `((Room *) 0)->door`, the older way to ask where a field stands. Rust never looks behind an empty pointer.
pub fn offset_from_nothing<'a>(place: N<'a>, ctx: &Ctx<'a>) -> Option<String> {
    let (mut at, mut steps) = (super::expr::bare(place), Vec::new());
    while at.kind == "MemberExpr" {
        let base = super::expr::bare(*at.inner().first()?);
        let id = at.decl_id;
        let (name, owner) = (&ctx.known.fields.get(id)?.name, ctx.known.owner(id)?);
        steps.push(format!("std::mem::offset_of!({}, {name})", ctx.known.places.class(owner.id)?.path));
        if at.arrow {
            let zero = base.kind.ends_with("CastExpr") && crate::ast::walk(base).last().is_some_and(|z| z.kind == "IntegerLiteral" && z.value == Some("0"))
                && crate::ast::walk(base).all(|k| k.kind.ends_with("CastExpr") || matches!(k.kind, "ParenExpr" | "IntegerLiteral"));
            if !zero {
                return None;
            }
            return Some(format!("({})", steps.join(" + ")));
        }
        at = base;
    }
    None
}

/// True for a field of the record or of an unnamed record in it.
fn has_field(record: N<'_>, field: &str) -> bool {
    record.inner().iter().any(|k| (matches!(k.kind, "FieldDecl" | "IndirectFieldDecl")) && k.name() == field)
}

/// Adds the steps to `field`, through unnamed members if need be. Gives its type.
fn descend<'a>(ty: &str, field: &str, sum: &mut Vec<String>, ctx: &Ctx<'a>) -> Result<String, String> {
    let mut records = ctx.known.records(ty);
    if records.len() > 1 {
        // Several have this name. The one that is meant has the field.
        records.retain(|r| has_field(r, field));
    }
    let [record] = records.as_slice() else { return Err(format!("offsetof: {ty} is not one known record")) };
    let rust = types::map_cpp_type(ty, ctx);
    let fields = fields_of(record);
    if fields.iter().any(|(_, f)| f.bit_field) {
        return Err("offsetof: record with bit fields".into());
    }
    if let Some((name, f)) = fields.iter().find(|(_, f)| f.name() == field) {
        sum.push(format!("std::mem::offset_of!({rust}, {name})"));
        return Ok(f.plain_type().to_owned());
    }
    for (name, f) in fields.iter().filter(|(_, f)| f.name().is_empty()) {
        let mut below = vec![format!("std::mem::offset_of!({rust}, {name})")];
        if let Ok(found) = descend(f.plain_type(), field, &mut below, ctx) {
            sum.extend(below);
            return Ok(found);
        }
    }
    Err(format!("offsetof: {field} is not a field of {ty}"))
}

/// The fields that lead from an object of one class to the part of it that is `to`, and whether
/// that part stands at the very start.
pub fn base_path<'a>(from: &str, to: &str, ctx: &Ctx<'a>) -> Option<(Vec<String>, bool)> {
    let (from, to) = both(from, to, ctx)?;
    base_path_of(from, to, ctx)
}

/// The records of two types.
fn both<'a>(from: &str, to: &str, ctx: &Ctx<'a>) -> Option<(N<'a>, N<'a>)> {
    let clean = |t: &str| types::strip_cv(t.trim_end_matches([' ', '*', '&']));
    // Several classes can have the short name: then the type that it is in Rust says which one.
    let find = |t: &str| {
        let all = ctx.known.records(&clean(t));
        let sure = (all.len() != 1).then(|| ctx.known.places.path_class(&types::map_cpp_type(&clean(t), ctx))).flatten().map(|c| c.node);
        sure.or(all.first().copied()).or_else(|| {
            // `typedef Base<T> Parent;` in the class
            let path = types::map_cpp_type(&clean(t), ctx);
            let (_, says, scope) = ctx.known.places.aliases.iter().find(|a| a.0 == path)?;
            ctx.known.places.record(says.plain_type(), scope)
        })
    };
    Some((find(from)?, find(to)?))
}

/// A part `to` of a library that is itself in another part of that library: the fields up to the outer one, which has
/// no parts here.
pub fn library_path<'a>(from: &str, to: &str, ctx: &Ctx<'a>) -> Option<Vec<String>> {
    let (mut at, to) = both(from, to, ctx)?;
    let outside = |n: N<'a>| ctx.known.places.project && ctx.known.places.class(n.id).is_none();
    let mut path = Vec::new();
    while !outside(at) {
        let (field, next) = at.bases().iter().find_map(|b| {
            let of = ctx.known.base(at, b.plain_type())?;
            base_path_of(of, to, ctx)?;
            Some((base_field(b.plain_type(), ctx), of))
        })?;
        path.push(field);
        at = next;
    }
    (at.id != to.id && !path.is_empty()).then_some(path)
}

pub fn base_path_of<'a>(from: N<'a>, to: N<'a>, ctx: &Ctx<'a>) -> Option<(Vec<String>, bool)> {
    fn go<'a>(at: N<'a>, to: N<'a>, ctx: &Ctx<'a>) -> Option<(Vec<String>, bool)> {
        if at.id == to.id {
            return Some((Vec::new(), true));
        }
        let own_table = super::dispatch::makes_table(at, ctx);
        at.bases().iter().enumerate().find_map(|(i, b)| {
            let (mut path, start) = go(ctx.known.base(at, b.plain_type())?, to, ctx)?;
            path.insert(0, base_field(b.plain_type(), ctx));
            Some((path, start && i == 0 && !own_table))
        })
    }
    go(from, to, ctx)
}

/// The value of parameter `i` of the function with this declaration.
pub fn default_argument<'a>(id: &'a str, i: usize, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let key = (ctx.known.first(id), i);
    let value = *ctx.known.defaults.get(&key).ok_or("default argument declaration unavailable")?;
    if !ctx.expanding.insert(key) {
        return Err("recursive default argument".into());
    }
    let result = expr::draft_expr(value, ctx);
    ctx.expanding.remove(&key);
    result
}

/// `using Base::Base;`: Clang writes out those that this file uses.
pub fn taken_over(ctor: N<'_>) -> bool {
    ctor.kind == "CXXConstructorDecl" && ctor.is_implicit && ctor.inner().iter().filter(|k| k.kind == "CXXCtorInitializer").flat_map(|k| k.inner()).any(|v| v.kind == "CXXInheritedCtorInitExpr")
}

fn without_promise(ty: &str) -> &str {
    ty.split(" noexcept").next().unwrap_or(ty)
}

/// The constructor of a base that `ctor` was taken over from, with that base and its name there.
pub fn origin<'a>(class: N<'a>, ctor: N<'a>, ctx: &Ctx<'a>) -> Option<(&'a str, N<'a>, String, N<'a>)> {
    let said = ctor.inner().iter().find(|k| k.inner().first().is_some_and(|v| v.kind == "CXXInheritedCtorInitExpr"))?.part("baseInit").first()?.plain_type();
    let base = ctx.known.base(class, said)?;
    let (name, from) = made(base).into_iter().find(|(_, k)| without_promise(k.plain_type()) == without_promise(ctor.plain_type()))?;
    Some((said, base, name, from))
}

/// The written constructor behind one that was taken over, maybe over several classes.
fn first_said<'a>(class: Option<N<'a>>, ctor: N<'a>, ctx: &Ctx<'a>) -> N<'a> {
    let (mut class, mut at) = (class, ctor);
    while taken_over(at) && let Some((_, base, _, from)) = class.and_then(|c| origin(c, at, ctx)) {
        (class, at) = (Some(base), from);
    }
    at
}

/// The constructors of a class that are written, each with its name. A version of a template is
/// named after what it takes: another file may know other versions.
pub fn made<'a>(record: N<'a>) -> Vec<(String, N<'a>)> {
    let mut place = 0;
    record.inner().iter().filter(|k| (!k.is_implicit || taken_over(k)) && !k.is_deleted).flat_map(|k| match k.kind {
        "CXXConstructorDecl" if taken_over(k) => vec![(format!("new_taken_{}", types::mangle_template_type(without_promise(k.plain_type()))), *k)],
        "CXXConstructorDecl" => {
            place += 1;
            vec![(if place == 1 { "new".to_owned() } else { format!("new_{}", place - 1) }, *k)]
        }
        "FunctionTemplateDecl" => k.inner().iter().filter(|v| v.kind == "CXXConstructorDecl" && super::templates::is_version(v))
            .map(|v| (format!("new_{}", super::templates::version_said(v)), *v)).collect(),
        _ => vec![],
    }).collect()
}

/// The constructors that this use can mean, each with its name when it is written.
/// Clang names only the type of the class and of the constructor.
pub fn constructors<'a>(node: N<'a>, ctx: &Ctx<'a>) -> Vec<(Option<String>, N<'a>)> {
    let Some(sig) = node.part("ctorType").first().map(|t| t.qual) else { return Vec::new() };
    ctx.known.records(node.plain_type()).iter().flat_map(|r| {
        let silent = r.inner().iter().filter(|k| k.kind == "CXXConstructorDecl" && (k.is_implicit && !taken_over(k) || k.is_deleted)).map(|k| (None, *k));
        made(r).into_iter().map(|(name, k)| (Some(name), k)).chain(silent).filter(|(_, k)| k.qual == sig).collect::<Vec<_>>()
    }).collect()
}

pub fn construct_arguments<'a>(class: Option<N<'a>>, args: &[N<'a>], found: &[(Option<String>, N<'a>)], ctx: &mut Ctx<'a>) -> Result<Vec<String>, String> {
    // The compiler's own copying is written as `clone`, which takes the value itself.
    let ty = |i: usize| {
        let mut all = found.iter().filter(|(_, c)| (!c.is_implicit || taken_over(c)) && !c.is_defaulted)
            .map(|(_, c)| c.inner().iter().filter(|p| p.kind == "ParmVarDecl").nth(i).map_or("", |p| p.plain_type()));
        let first = all.next()?;
        all.all(|t| t == first).then_some(first)
    };
    // A constructor of a library that the file does not show: its own version here has the values that C++ leaves out.
    let own = class.is_some_and(|c| ctx.known.places.class(c.id).is_some());
    let args: Vec<N<'a>> = args.iter().copied().filter(|a| own || !found.is_empty() || a.kind != "CXXDefaultArgExpr" || !a.inner().is_empty()).collect();
    args.into_iter().enumerate().map(|(i, a)| {
        if a.kind != "CXXDefaultArgExpr" || !a.inner().is_empty() {
            let value = expr::draft_expr(a, ctx)?;
            return Ok(ty(i).map_or_else(|| value.clone(), |ty| super::class::lent(&value, a, ty, ctx)));
        }
        // Of several constructors only those can be meant that take such a value there.
        let takes = |c: N<'a>| c.inner().iter().filter(|p| p.kind == "ParmVarDecl").nth(i).is_some_and(|p| p.plain_type() == a.plain_type());
        let some = found.iter().any(|(_, c)| takes(*c));
        let mut values = found.iter().filter(|(_, c)| !some || takes(*c)).map(|(_, c)| default_argument(first_said(class, *c, ctx).id, i, ctx)).collect::<Result<Vec<_>, _>>()?;
        values.dedup();
        match values.len() {
            0 => Err("default argument of an unknown constructor".into()),
            1 => Ok(values.remove(0)),
            _ => Err("default argument differs between constructors".into()),
        }
    }).collect()
}

/// `Pair{1, 2}` as a struct. None when the type is not a record that is known here.
pub fn record_list<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<Option<String>, String> {
    if node.plain_type().trim_end().ends_with(']') {
        return Ok(None); // a table of records
    }
    let ty = types::map_cpp_type(node.plain_type(), ctx);
    let records = ctx.known.records(node.plain_type());
    let Some(record) = records.first().copied().filter(|_| !node.plain_type().contains("std::") || (ty.starts_with("crate::cpp::") && !ty.starts_with(super::library::MODULE))) else { return Ok(None) };
    let names = |r: N<'a>| fields_of(r).into_iter().map(|f| f.0).collect::<Vec<_>>();
    if records.iter().any(|r| names(r) != names(record)) {
        return Err(format!("{ty} is more than one record"));
    }
    // `Type& name{other}` is `other` itself.
    if let [one] = node.inner() && one.kind != "InitListExpr" && types::map_cpp_type(one.plain_type(), ctx) == ty {
        return expr::draft_expr(one, ctx).map(Some);
    }
    let fields = fields_of(record);
    if record.tag == "union" {
        let Some(k) = node.inner().first() else { return Ok(Some(format!("{ty}::default()"))) };
        let id = node.part("field").first().map_or("", |f| f.id);
        let f = ctx.known.fields.get(id).ok_or("union value without its field")?;
        let (name, wrapped) = (f.name.clone(), f.wrapped);
        super::library::field(node.plain_type(), &name, f, ctx);
        let value = match k.kind {
            "CXXDefaultInitExpr" => return Ok(Some(format!("{ty}::default()"))),
            _ => expr::draft_expr(k, ctx)?,
        };
        let value = if wrapped { format!("std::mem::ManuallyDrop::new({value})") } else { value };
        return Ok(Some(format!("{{ let mut __u = {ty}::default(); __u.{name} = {value}; __u }}")));
    }
    let bases: Vec<String> = record.bases().iter().map(|b| base_field(b.plain_type(), ctx)).collect();
    if node.inner().len() != bases.len() + fields.len() {
        return Err(format!("{ty} has other fields than its list of values"));
    }
    if ty.starts_with(super::library::MODULE) {
        if !bases.is_empty() {
            return Err("list of values for an object of a library that has parts".into());
        }
        for (_, f) in &fields {
            if let Some(f) = ctx.known.fields.get(f.id) {
                super::library::field(node.plain_type(), &f.name, f, ctx);
            }
        }
        if node.inner().is_empty() {
            return Ok(Some(types::default_value_for(&ty)));
        }
    }
    let mut out = Vec::new();
    for (i, k) in node.inner().iter().enumerate() {
        let (name, field) = match i.checked_sub(bases.len()) {
            None => (bases[i].clone(), None),
            Some(at) => (fields[at].0.clone(), Some(fields[at].1)),
        };
        let value = if k.kind == "CXXDefaultInitExpr" {
            let value = field.and_then(own_value).ok_or("default member value is missing")?;
            if crate::ast::walk(value).any(|x| x.kind == "CXXThisExpr") {
                return Err("default member value uses another member".into());
            }
            expr::draft_value(value, ctx)?
        } else {
            expr::draft_value(k, ctx)?
        };
        let value = match field { Some(f) if types::held(f.plain_type()).is_some() => expr::address(&value, f.plain_type()), _ => value };
        out.push(format!("{name}: {value}"));
    }
    // This system's has less in it than the one that is here.
    if ty.ends_with("::CppDate") && !out.iter().any(|f| f.starts_with("tm_zone")) {
        out.push("..Default::default()".into());
    }
    Ok(Some(if out.is_empty() { ty } else { format!("({ty} {{ {} }})", out.join(", ")) }))
}

/// The name of the part that is a base class, without `base_`. Several lambdas can have one type, so each goes by its place.
pub fn base_short(raw: &str, ctx: &Ctx<'_>) -> String {
    if raw.contains("(lambda at ") {
        return types::mangle_template_type(raw);
    }
    let ty = types::map_cpp_type(raw, ctx);
    let last = ty.rsplit("::").next().unwrap_or(&ty);
    if last.chars().all(|c| c.is_alphanumeric() || c == '_') { last.to_owned() } else { types::mangle_template_type(&ty) }
}

pub fn base_field(raw: &str, ctx: &Ctx<'_>) -> String {
    format!("base_{}", base_short(raw, ctx))
}

/// Rust reads a union, a pointer or a shared variable only in `unsafe`. The whole body gets it,
/// so that places stay places.
pub fn guarded<'a>(body: N<'a>, indent: usize, lines: Vec<String>, ctx: &Ctx<'a>) -> Vec<String> {
    if !expr::is_unsafe(body, ctx) {
        return lines;
    }
    let pad = "    ".repeat(indent);
    let mut out = vec![format!("{pad}unsafe {{")];
    out.extend(lines);
    out.push(format!("{pad}}}"));
    out
}

/// `operator+` -> `op_add`, `operator""_KiB` -> `lit_KiB`, `operator Color` -> `op_to_Color`
pub fn function_name(raw: &str) -> String {
    let Some(what) = raw.strip_prefix("operator").filter(|w| !w.starts_with(|c: char| c.is_alphanumeric() || c == '_')) else {
        return ident(raw);
    };
    if let Some(end) = what.trim_start().strip_prefix("\"\"") {
        return format!("lit_{}", end.trim().trim_start_matches('_'));
    }
    let name = match what.trim() {
        "+" => "add", "-" => "sub", "*" => "mul", "/" => "div", "%" => "rem",
        "==" => "eq", "!=" => "ne", "<" => "lt", "<=" => "le", ">" => "gt", ">=" => "ge", "<=>" => "cmp",
        "&" => "bitand", "|" => "bitor", "^" => "bitxor", "~" => "bitnot", "<<" => "shl", ">>" => "shr",
        "&&" => "and", "||" => "or", "!" => "not", "=" => "assign",
        "+=" => "add_assign", "-=" => "sub_assign", "*=" => "mul_assign", "/=" => "div_assign", "%=" => "rem_assign",
        "&=" => "bitand_assign", "|=" => "bitor_assign", "^=" => "bitxor_assign", "<<=" => "shl_assign", ">>=" => "shr_assign",
        "++" => "inc", "--" => "dec", "->" => "arrow", "->*" => "arrow_mul", "," => "comma", "[]" => "index", "()" => "call",
        ty => {
            // `long` has 64 bits on one system and is `long long` on the other.
            let marks = ty.replace("long long", "long").replace("long", "long long").replace("long long double", "long double");
            return format!("op_to_{}", types::mangle_template_type(&marks));
        }
    };
    format!("op_{name}")
}
