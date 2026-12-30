//! What a use does not say itself: default arguments, default member values, the names given to
//! unnamed members, and what `offsetof` was asked. It is collected once from the whole unit.
use super::{Ctx, expr, types};
use crate::ast::N;
use crate::types::{ident, plain_name};
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

/// How a field is reached in Rust.
pub struct Field {
    pub name: String,
    pub in_union: bool,
    /// Not a plain number or pointer, so a union keeps it in `ManuallyDrop`.
    pub wrapped: bool,
}

type Macro = (Vec<String>, String);

#[derive(Default)]
pub struct Known<'a> {
    /// The value of a parameter, under the first declaration of its function.
    defaults: HashMap<(&'a str, usize), N<'a>>,
    /// A declaration and the one before it.
    before: HashMap<&'a str, &'a str>,
    /// Short name -> full name and record.
    records: HashMap<String, Vec<(String, N<'a>)>>,
    pub fields: HashMap<&'a str, Field>,
    files: BTreeSet<&'a str>,
    macros: OnceCell<HashMap<String, Option<Macro>>>,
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
                        let wrapped = in_union && !is_plain(&types::map_cpp_type(f.plain_type(), ctx));
                        known.fields.insert(f.id, Field { name, in_union, wrapped });
                    }
                }
                _ => {}
            }
            todo.extend(n.kids.iter().map(|k| (*k, below.clone())));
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

    fn first(&self, id: &'a str) -> &'a str {
        let mut at = id;
        for _ in 0..1000 {
            match self.before.get(at) { Some(b) => at = b, None => break }
        }
        at
    }

    /// The records that a type can mean: those with the full name if there are any.
    pub fn records(&self, ty: &str) -> Vec<N<'a>> {
        let full = types::unnamed_type(ty).unwrap_or_else(|| without_arguments(&types::strip_cv(ty)));
        let full = full.trim().trim_start_matches("::");
        let short = full.rsplit("::").next().unwrap_or(full);
        let all = self.records.get(short).map_or(&[][..], |v| v);
        let exact: Vec<_> = all.iter().filter(|r| r.0 == full).map(|r| r.1).collect();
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
                    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') || !body.contains("offsetof") {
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

/// Clang's listing has only the type of an `offsetof`, so what it asks is read from the source.
/// One offset for each step: a field of a union may be wrapped, and Rust does not look through that.
pub fn offset_of<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let bytes = std::fs::read(node.begin.file).map_err(|_| "offsetof: its source file is missing")?;
    let from = bytes.get(node.begin.offset..).ok_or("offsetof: not in its source file")?;
    let text = String::from_utf8_lossy(&from[..from.len().min(4000)]).into_owned();
    let (name, args) = call_parts(&text).ok_or("offsetof: cannot be read")?;
    let written = if matches!(name, "offsetof" | "__builtin_offsetof") {
        args.iter().map(|a| a.to_string()).collect::<Vec<_>>()
    } else {
        let (params, body) = ctx.known.macro_named(name).ok_or_else(|| format!("offsetof: written by the macro {name}"))?;
        if params.len() != args.len() || body.matches("offsetof").count() != 1 {
            return Err(format!("offsetof: written by the macro {name}"));
        }
        let mut body = body[body.find("offsetof").unwrap_or(0)..].to_owned();
        for (p, a) in params.iter().zip(&args) {
            body = replace_word(&body, p, a);
        }
        call_parts(&body).ok_or("offsetof: cannot be read")?.1.iter().map(|a| a.to_string()).collect()
    };
    let [ty, path] = written.as_slice() else { return Err("offsetof: cannot be read".into()) };
    let (mut ty, mut sum) = (ty.clone(), Vec::new());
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

/// The value of parameter `i` of the function with this declaration.
pub fn default_argument<'a>(id: &'a str, i: usize, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let key = (ctx.known.first(id), i);
    let value = *ctx.known.defaults.get(&key).ok_or("default argument declaration unavailable")?;
    if !ctx.expanding.insert(key) {
        return Err("recursive default argument".into());
    }
    // It was written elsewhere, where the local names of this function mean nothing.
    let locals = std::mem::take(&mut ctx.ref_locals);
    let result = expr::draft_expr(value, ctx);
    ctx.ref_locals = locals;
    ctx.expanding.remove(&key);
    result
}

/// The constructors that this use can mean, each with its place among those that are drafted.
/// Clang names only the type of the class and of the constructor.
pub fn constructors<'a>(node: N<'a>, ctx: &Ctx<'a>) -> Vec<(Option<usize>, N<'a>)> {
    let Some(sig) = node.part("ctorType").first().map(|t| t.qual) else { return Vec::new() };
    ctx.known.records(node.plain_type()).iter().flat_map(|r| {
        let mut place = 0;
        r.inner().iter().filter(|k| k.kind == "CXXConstructorDecl").filter_map(move |k| {
            let at = (!k.is_implicit && !k.is_deleted).then(|| { place += 1; place - 1 });
            (k.qual == sig).then_some((at, *k))
        })
    }).collect()
}

pub fn construct_arguments<'a>(args: &[N<'a>], found: &[(Option<usize>, N<'a>)], ctx: &mut Ctx<'a>) -> Result<Vec<String>, String> {
    args.iter().enumerate().map(|(i, a)| {
        if a.kind != "CXXDefaultArgExpr" || !a.inner().is_empty() {
            return expr::draft_expr(a, ctx);
        }
        let mut values = found.iter().map(|(_, c)| default_argument(c.id, i, ctx)).collect::<Result<Vec<_>, _>>()?;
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
    let Some(record) = records.first().copied().filter(|_| !node.plain_type().contains("std::")) else { return Ok(None) };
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
        let value = match k.kind {
            "CXXDefaultInitExpr" => return Ok(Some(format!("{ty}::default()"))),
            _ => expr::draft_expr(k, ctx)?,
        };
        let value = if wrapped { format!("std::mem::ManuallyDrop::new({value})") } else { value };
        return Ok(Some(format!("{{ let mut __u = {ty}::default(); __u.{name} = {value}; __u }}")));
    }
    let bases: Vec<String> = record.bases().iter().map(|b| base_field(&types::map_cpp_type(b.plain_type(), ctx))).collect();
    if node.inner().len() != bases.len() + fields.len() {
        return Err(format!("{ty} has other fields than its list of values"));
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
            expr::draft_expr(value, ctx)?
        } else {
            expr::draft_expr(k, ctx)?
        };
        out.push(format!("{name}: {value}"));
    }
    Ok(Some(if out.is_empty() { ty } else { format!("({ty} {{ {} }})", out.join(", ")) }))
}

pub fn base_field(rust_ty: &str) -> String {
    format!("base_{}", rust_ty.rsplit("::").next().unwrap_or(rust_ty))
}

/// Rust reads a union only in `unsafe`. The whole body gets it, so that places stay places.
pub fn guarded<'a>(body: N<'a>, indent: usize, lines: Vec<String>, ctx: &Ctx<'a>) -> Vec<String> {
    let reads = crate::ast::walk(body).any(|n| n.kind == "MemberExpr" && ctx.known.fields.get(n.decl_id).is_some_and(|f| f.in_union));
    if !reads {
        return lines;
    }
    let pad = "    ".repeat(indent);
    let mut out = vec![format!("{pad}unsafe {{")];
    out.extend(lines);
    out.push(format!("{pad}}}"));
    out
}

/// `operator""_KiB` -> `lit_KiB`
pub fn function_name(raw: &str) -> String {
    match raw.strip_prefix("operator\"\"") {
        Some(end) => format!("lit_{}", end.trim().trim_start_matches('_')),
        None => ident(raw),
    }
}
