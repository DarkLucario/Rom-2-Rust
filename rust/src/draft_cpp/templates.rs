//! Phase 4: Concrete C++ template instantiations and lambda expressions.
use super::{Ctx, class, draft_free_fn, stmt, types};
use crate::ast::{N, walk};
use crate::types::ident;

fn is_concrete_fn_spec(spec: N<'_>) -> bool {
    !spec.mangled.is_empty()
        && spec.inner().iter().any(|c| c.kind == "CompoundStmt")
}

/// A method that was made from a template, not the template itself.
pub fn is_version(method: N<'_>) -> bool {
    method.inner().iter().any(|a| a.kind == "TemplateArgument")
}

/// A class that was made from a template.
pub fn is_class_version(class: N<'_>) -> bool {
    class.kind == "ClassTemplateSpecializationDecl"
}

/// What tells a version of a function template from the others. Its type alone does not: `size<A>()` and
/// `size<B>()` have the same one. No file knows all versions, so each name has to say everything itself.
pub fn version_said(node: N<'_>) -> String {
    let mut of = arguments(node);
    // `Letters<&Swizzle::First>`
    of.extend(node.inner().iter().filter(|a| a.kind == "TemplateArgument").flat_map(|a| a.part("decl")).map(|d| d.name().to_owned()).filter(|n| !n.is_empty()));
    let ty = types::mangle_template_type(node.plain_type());
    if of.is_empty() { ty } else { format!("{ty}_of_{}", types::mangle_template_type(&of.join(", "))) }
}

/// Each version of a class template has its own name, the one that `Box<int>` gets where it is used.
pub fn spec_name(node: N<'_>) -> String {
    format!("{}_{}", ident(node.name()), types::mangle_template_type(&arguments(node).join(", ")))
}

thread_local! {
    /// The arguments of versions where Clang's listing says less than its types do. See `learn`.
    static SAID: std::cell::RefCell<std::collections::HashMap<String, Vec<String>>> = std::cell::RefCell::default();
}

/// Clang writes the argument 55233 of a `u16` as -10303, and of `&Room::door` only `door`. Where a type names
/// the version it says `Box<55233, &Room::door>`, and both have to give one name.
pub fn learn(root: N<'_>) {
    let mut whole: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    let mut todo = vec![(root, String::new())];
    while let Some((n, scope)) = todo.pop() {
        let below = match n.kind {
            "NamespaceDecl" if n.name().is_empty() => format!("{scope}(anonymous namespace)::"),
            "NamespaceDecl" | "CXXRecordDecl" | "RecordDecl" if !n.name().is_empty() => format!("{scope}{}::", n.name()),
            "FieldDecl" | "VarDecl" | "FunctionDecl" | "CXXMethodDecl" => { whole.insert(n.id, format!("{scope}{}", n.name())); continue }
            "TranslationUnitDecl" | "LinkageSpecDecl" | "ClassTemplateDecl" => scope,
            _ => continue,
        };
        todo.extend(n.inner().iter().map(|k| (*k, below.clone())));
    }
    let mut said = std::collections::HashMap::new();
    for t in walk(root).filter(|n| n.kind == "ClassTemplateDecl") {
        let takes: Vec<&str> = t.inner().iter().filter(|p| p.kind.starts_with("NonType") || p.kind.starts_with("Template")).map(|p| p.plain_type()).collect();
        for v in t.inner().iter().filter(|v| v.kind == "ClassTemplateSpecializationDecl") {
            let (mut all, mut other) = (Vec::new(), false);
            for (i, a) in v.inner().iter().filter(|a| a.kind == "TemplateArgument").enumerate() {
                let bits = match takes.get(i).or(takes.last()).map_or("", |t| t.trim_end_matches("...").trim()) {
                    "unsigned char" | "char8_t" => 8, "unsigned short" | "char16_t" | "wchar_t" => 16, "unsigned int" | "unsigned long" | "char32_t" => 32, "unsigned long long" => 64, _ => 0,
                };
                let mut own = Vec::new();
                add(*a, &mut own);
                for one in &mut own {
                    if bits > 0 && one.starts_with('-') && let Ok(n) = one.parse::<i128>() {
                        *one = (n + (1i128 << bits)).to_string();
                        other = true;
                    }
                }
                if own.is_empty() && let Some(path) = a.part("decl").first().and_then(|d| whole.get(d.id)) {
                    own.push(format!("&{path}"));
                    other = true;
                }
                all.extend(own);
            }
            if other {
                said.insert(v.id.to_owned(), all);
            }
        }
    }
    SAID.with(|s| *s.borrow_mut() = said);
}

/// The values and types in one argument, which can be a list.
fn add(a: N<'_>, out: &mut Vec<String>) {
    match a.value {
        Some(v) => out.push(v.to_owned()),
        None if !a.plain_type().is_empty() => out.push(a.plain_type().to_owned()),
        None => a.inner().iter().filter(|a| a.kind == "TemplateArgument").for_each(|a| add(*a, out)),
    }
}

/// What a version of a template was made from.
pub fn arguments(node: N<'_>) -> Vec<String> {
    if let Some(said) = SAID.with(|s| s.borrow().get(node.id).cloned()) {
        return said;
    }
    let mut all = Vec::new();
    node.inner().iter().filter(|a| a.kind == "TemplateArgument").for_each(|a| add(*a, &mut all));
    all
}

/// Pre-indexes concrete template instantiations emitted by clang++ so call sites resolve directly to Rust names.
pub fn index_instantiations<'a>(root: N<'a>, ctx: &mut Ctx<'a>) {
    for node in walk(root) {
        if node.kind == "FunctionTemplateDecl" {
            let base = node.name();
            for spec in node.inner().iter().filter(|k| k.kind == "FunctionDecl" && is_concrete_fn_spec(k)) {
                let sig = version_said(spec);
                let name = format!("{}_{sig}", super::known::function_name(base));
                if !spec.id.is_empty() {
                    ctx.template_names.insert(spec.id, name);
                }
            }
        } else if node.kind == "ClassTemplateSpecializationDecl" && node.complete && !node.name().is_empty() {
            let name = spec_name(node);
            if !node.id.is_empty() {
                ctx.template_names.insert(node.id, name);
            }
        }
    }
}

/// Lowers every concrete class specialization under a `ClassTemplateDecl` (skips uninstantiated template syntax).
pub fn draft_class_template<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let known = ctx.known.clone();
    for spec in node.inner().iter().filter(|k| k.kind == "ClassTemplateSpecializationDecl") {
        if spec.complete {
            draft_class_spec(spec, ctx);
        } else if known.places.project && !ctx.versions && super::places::is_unit(node.loc.file)
            && let Some(whole) = known.places.class(spec.id).map(|c| c.node).filter(|c| c.complete && super::places::is_unit(c.loc.file)) {
            // Announced in a header, written here: Clang lists it where it was announced.
            if !ctx.emitted.contains(&format!("spec:{}", whole.id)) {
                draft_class_spec(whole, ctx);
            }
        }
    }
}

pub fn draft_class_spec<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    ctx.emitted.insert(format!("spec:{}", node.id));
    // One in a class has the name of the class before its own.
    let placed = ctx.known.places.class(node.id).and_then(|c| c.path.rsplit("::").next()).map(str::to_owned);
    let name = placed.or_else(|| ctx.template_names.get(node.id).cloned()).unwrap_or_else(|| spec_name(node));
    let known = ctx.known.clone();
    let around = known.places.made_for.replace(made_for(node));
    class::draft_class_as(node, &name, ctx);
    known.places.made_for.replace(around);
}

/// Lowers every concrete function specialization under a `FunctionTemplateDecl`.
pub fn draft_fn_template<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    for spec in node.inner().iter().filter(|k| k.kind == "FunctionDecl") {
        draft_fn_spec(node, spec, ctx);
    }
}

pub fn draft_fn_spec<'a>(node: N<'a>, spec: N<'a>, ctx: &mut Ctx<'a>) {
    let base = node.name();
    if is_concrete_fn_spec(spec) {
        let fallback = format!("{}_{}", super::known::function_name(base), version_said(spec));
        let name = ctx.template_names.get(spec.id).cloned().unwrap_or(fallback);
        let new = spec.mangled.is_empty() || ctx.emitted.insert(format!("fn-version:{}", spec.mangled));
        if ctx.emitted.insert(format!("fn:{}{name}", ctx.scope)) {
            with_packs(node, spec, ctx, |ctx| draft_free_fn(spec, Some(&name), ctx));
        } else if new && !spec.mangled.is_empty() {
            // The other one would run in its place, and nobody would see it.
            ctx.deferred.push((name, "two versions of a template with one name".into()));
        }
    }
}

/// Drafts a version of a function template that knows how much its packs hold, when all hold the same.
pub fn with_packs<'a, R>(template: N<'a>, version: N<'a>, ctx: &mut Ctx<'a>, draft: impl FnOnce(&mut Ctx<'a>) -> R) -> R {
    let packs: Vec<usize> = version.inner().iter().filter(|a| a.kind == "TemplateArgument" && a.value.is_none() && a.plain_type().is_empty())
        .map(|a| a.inner().iter().filter(|k| k.kind == "TemplateArgument").count()).collect();
    let pattern = template.inner().iter().find(|k| matches!(k.kind, "FunctionDecl" | "CXXMethodDecl") && !is_version(k));
    let names = template.inner().iter().filter(|k| k.kind.starts_with("Template") || k.kind.starts_with("NonTypeTemplate"))
        .chain(pattern.into_iter().flat_map(|p| p.inner()).filter(|k| k.kind == "ParmVarDecl")).map(|k| k.name()).filter(|n| !n.is_empty()).collect();
    let known = ctx.known.clone();
    // A method that is a template of its own, too: its class was made for something as well.
    let around = known.places.made_for.borrow().clone();
    known.places.made_for.borrow_mut().extend(made_for(version));
    let old = (std::mem::replace(&mut ctx.pack, packs.first().copied().filter(|one| packs.iter().all(|p| p == one))), std::mem::replace(&mut ctx.pack_names, names));
    let out = draft(ctx);
    (ctx.pack, ctx.pack_names) = old;
    known.places.made_for.replace(around);
    out
}

/// The types that a version of a template is made for.
fn made_for(version: N<'_>) -> Vec<String> {
    let mut made_for = Vec::new();
    let mut todo: Vec<N<'_>> = version.inner().iter().filter(|a| a.kind == "TemplateArgument").copied().collect();
    while let Some(a) = todo.pop() {
        made_for.push(types::strip_cv(a.plain_type().trim_end_matches(['*', '&', ' '])));
        todo.extend(a.inner().iter().filter(|k| k.kind == "TemplateArgument"));
    }
    made_for
}

/// A C++ `LambdaExpr` in the type that `types::lambda` gives it.
pub fn draft_lambda<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let closure = draft_closure(node, ctx)?;
    Ok(match types::lambda(node.plain_type(), ctx).as_deref().and_then(|t| t.strip_prefix("Option<")?.strip_suffix('>')) {
        Some(held) => format!("Some(std::sync::Arc::new({closure}) as {held})"),
        None => closure,
    })
}

/// Lowers a C++ `LambdaExpr` into a Rust closure.
pub fn draft_closure<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let all = versions_of(node);
    let said = |v: &N<'a>| types::mangle_template_type(v.plain_type());
    if let [first, rest @ ..] = all.as_slice() && rest.iter().any(|v| said(v) != said(first)) {
        return Err("lambda with several versions where it is not called by its name".into());
    }
    draft_closure_as(node, all.last().copied(), ctx)
}

/// `impl Fn(A) -> R` for a lambda that stands there, or that has a name.
pub fn says(node: N<'_>, ctx: &Ctx<'_>) -> Option<String> {
    let node = super::expr::bare(node);
    let named = super::expr::copied(node).unwrap_or(node);
    if named.kind == "DeclRefExpr" {
        return ctx.lambdas.get(named.refers()?.id).cloned();
    }
    if node.kind != "LambdaExpr" {
        return None;
    }
    let of = |n: &N<'_>| types::mangle_template_type(n.plain_type());
    let all = versions_of(node);
    if all.iter().any(|v| of(v) != of(&all[0])) {
        return None;
    }
    let own = node.inner().iter().filter(|k| k.kind == "CXXRecordDecl").flat_map(|r| r.inner()).find(|k| k.kind == "CXXMethodDecl" && k.name() == "operator()").copied();
    let call = all.first().copied().or(own)?;
    let takes: Vec<String> = call.inner().iter().filter(|k| k.kind == "ParmVarDecl").map(|p| types::map_held(p.plain_type(), ctx)).collect();
    let result = crate::compare_cpp::split_fn_signature(call.plain_type())?.0;
    let gives = types::map_held(&super::given_back(result, call), ctx);
    if gives.contains("lambda") || takes.iter().any(|t| t.contains("lambda")) || gives == "auto" {
        return None;
    }
    Some(format!("impl Fn({}){}", takes.join(", "), if gives == "()" { String::new() } else { format!(" -> {gives}") }))
}

/// What the program makes of a lambda with `auto`: one body for every list of types that it is called with.
pub fn versions_of<'a>(node: N<'a>) -> Vec<N<'a>> {
    node.inner().iter().filter(|k| k.kind == "CXXRecordDecl").flat_map(|r| r.inner())
        .filter(|k| k.kind == "FunctionTemplateDecl" && k.name() == "operator()").flat_map(|t| t.inner())
        .filter(|m| m.kind == "CXXMethodDecl" && is_version(m) && m.inner().iter().any(|n| n.kind == "CompoundStmt")).copied().collect()
}

/// The names between the brackets that stand for something new, in the order of the fields: `[a, &b = c, d{1}]` has none, `b` and `d`.
fn named_captures(node: N<'_>) -> Vec<Option<String>> {
    let Ok(bytes) = std::fs::read(node.begin.file) else { return vec![] };
    let Some(from) = bytes.get(node.begin.offset..).filter(|b| b.starts_with(b"[")) else { return vec![] };
    let (mut depth, mut end) = (0, 0);
    for (i, b) in from.iter().enumerate() {
        match b { b'[' | b'(' | b'{' => depth += 1, b']' | b')' | b'}' => depth -= 1, _ => {} }
        if depth == 0 {
            end = i;
            break;
        }
    }
    let text = String::from_utf8_lossy(from.get(1..end).unwrap_or_default()).into_owned();
    types::split_top(&text, ",").into_iter().map(str::trim).filter(|c| !matches!(*c, "" | "&" | "=")).map(|c| {
        let c = c.trim_start_matches('&').trim_start();
        let name: String = c.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let rest = c[name.len()..].trim_start();
        (rest.starts_with(['=', '{', '(']) && !name.is_empty()).then_some(name)
    }).collect()
}

pub fn draft_closure_as<'a>(node: N<'a>, version: Option<N<'a>>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    // Clang places the lambda's `CXXRecordDecl` (with `operator()`) as the first child of `LambdaExpr`.
    let record = node.inner().iter().find(|k| k.kind == "CXXRecordDecl")
        .ok_or("LambdaExpr missing closure CXXRecordDecl")?;
    let op = record.inner().iter().find(|k| matches!(k.kind, "CXXMethodDecl" | "FunctionTemplateDecl") && k.name() == "operator()")
        .ok_or("LambdaExpr missing operator()")?;
    let call_op = if let Some(version) = version {
        version
    } else if op.kind == "FunctionTemplateDecl" {
        // Prefer the instantiated body: dependent operators have concrete types there.
        op.inner().iter().rev().find(|m| m.kind == "CXXMethodDecl"
            && m.inner().iter().any(|n| n.kind == "CompoundStmt"))
            .ok_or("generic lambda missing call operator body")?
    } else {
        op
    };
    let body = call_op.inner().iter().find(|k| k.kind == "CompoundStmt")
        .ok_or("LambdaExpr missing body")?;

    let mut params = Vec::new();
    let given: Vec<N<'a>> = call_op.inner().iter().filter(|k| k.kind == "ParmVarDecl").copied().collect();
    for (idx, p) in given.iter().enumerate() {
        let pname = ctx.param(idx, p, &given[..idx]);
        let pty = types::map_held(p.plain_type(), ctx);
        if p.plain_type().contains("auto") {
            params.push(pname);
        } else {
            let change = super::expr::param_mut(p, Some(*body));
            params.push(format!("{change}{pname}: {pty}"));
        }
    }

    // What it uses of the function around it: Clang has a field for each, in the order of the values.
    let mut before = Vec::new();
    let mut bctx = ctx.child();
    bctx.making = false;
    let fields = record.inner().iter().filter(|k| k.kind == "FieldDecl");
    let values = node.inner().iter().filter(|k| !matches!(k.kind, "CXXRecordDecl" | "CompoundStmt"));
    let named = named_captures(node);
    for (i, (field, value)) in fields.zip(values).enumerate() {
        let of = super::expr::bare(value);
        // `[task = std::move(task)]`: a variable of its own, which Clang only shows where it is used.
        if let Some(Some(name)) = named.get(i) {
            let ids: std::collections::BTreeSet<&str> = crate::ast::walk(*body).filter_map(|n| n.refers()).filter(|r| r.kind == "VarDecl" && r.name() == name && !ctx.known.places.own.contains(r.id)).map(|r| r.id).collect();
            let own = ident(name);
            if field.plain_type().ends_with('&') {
                before.push(format!("let __ref_{own} = (&raw const {}).cast_mut();", super::expr::draft_expr(value, ctx)?));
                bctx.refs.extend(ids.into_iter().map(|id| (id, format!("__ref_{own}"))));
            } else {
                let ty = types::map_cpp_type(field.plain_type(), ctx);
                let ty = if super::known::is_plain(&ty) { format!(": {ty}") } else { String::new() };
                before.push(format!("let mut {own}{ty} = {};", super::expr::draft_value(value, ctx)?));
                bctx.parts.extend(ids.into_iter().map(|id| (id, own.clone())));
            }
            continue;
        }
        if of.kind == "CXXThisExpr" {
            // Something else in the same call may be looking at a part of it.
            let at = super::expr::draft_expr(of, ctx)?;
            before.push(format!("let __this = {};", if at == "(&raw mut *self)" { "(&raw const *self).cast_mut()".to_owned() } else { at }));
            bctx.me = "(*__this)";
        } else if field.plain_type().ends_with('&') {
            let var = of.refers().filter(|_| of.kind == "DeclRefExpr").ok_or("lambda that makes its own reference")?;
            if types::held(var.plain_type()).is_some() && !ctx.by_value.contains(var.id) || ctx.refs.contains_key(var.id) {
                continue; // a pointer already
            }
            let name = format!("__ref_{}", var.name());
            // One with `auto` stands there once for each version.
            let several: Vec<(&str, String)> = ctx.said_as.iter().filter(|(_, s)| {
                s.trim_start_matches("(*__ref_").trim_end_matches(')').strip_prefix(var.name()).and_then(|r| r.strip_prefix('_')).is_some_and(|n| n.parse::<usize>().is_ok())
            }).map(|(id, s)| (*id, s.clone())).collect();
            if !several.is_empty() && var.plain_type().contains("(lambda at ") {
                let mut several = several;
                several.sort_by(|a, b| a.1.cmp(&b.1));
                for (id, said) in several {
                    let own = format!("__ref_{}", said.trim_start_matches("(*__ref_").trim_end_matches(')'));
                    before.push(format!("let {own} = &raw const {said};"));
                    bctx.said_as.insert(id, format!("(*{own})"));
                }
                continue;
            }
            let place = super::expr::draft_expr(of, ctx)?;
            before.push(if types::is_fixed(var.plain_type()) { format!("let {name} = &raw const {place};") } else { format!("let {name} = (&raw const {place}).cast_mut();") });
            bctx.refs.insert(var.id, name);
        } else if of.kind != "DeclRefExpr" && let Some(copied) = super::expr::copied(value) {
            let name = super::expr::draft_expr(copied, ctx)?;
            if name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                before.push(format!("let mut {name} = {};", super::expr::draft_expr(value, ctx)?));
            }
        }
    }
    bctx.indent = 0;
    bctx.mut_locals = ctx.mut_locals.clone();
    bctx.bases = ctx.bases.clone();
    bctx.template_names = ctx.template_names.clone();
    let result = crate::compare_cpp::split_fn_signature(call_op.plain_type()).map_or("", |(r, _)| r);
    bctx.gives = types::held(result).map(|_| result.to_owned());
    stmt::draft_body(body, !matches!(result.trim(), "void" | "auto" | ""), &mut bctx)?;
    let flat_body = bctx.out.iter().map(|s| s.trim()).collect::<Vec<_>>().join(" ");
    // A number without a type would else be the usual one.
    let gives = if matches!(result.trim(), "void" | "") || result.contains("auto") { String::new() } else { types::map_held(result, ctx) };
    let gives = if super::known::is_plain(&gives) { format!(" -> {gives}") } else if result.trim() == "void" && (flat_body.contains("abort()") || flat_body.contains("::exit_")) {
        " -> ()".into() // also when it never gets there
    } else { String::new() };
    let mut closure = format!("move |{}|{gives} {{ {flat_body} }}", params.join(", "));
    // `mutable`: it keeps what it changes in its own copies.
    if !types::keeps(call_op) && !params.iter().any(|p| !p.contains(": ")) {
        let names: Vec<&str> = params.iter().map(|p| p.split(": ").next().unwrap_or(p).trim_start_matches("mut ")).collect();
        closure = format!("{{ let __kept = std::cell::UnsafeCell::new({closure}); move |{}| {{ #[allow(unused_unsafe)] unsafe {{ (*__kept.get())({}) }} }} }}", params.join(", "), names.join(", "));
    }
    Ok(if before.is_empty() { closure } else { format!("{{ {} {closure} }}", before.join(" ")) })
}
