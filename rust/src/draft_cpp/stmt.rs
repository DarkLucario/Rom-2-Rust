//! C++ statement lowering for `draft_cpp`.
use super::{Ctx, expr, types};
use crate::ast::N;
use crate::types::ident;

pub fn draft_compound<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    if node.inner().iter().any(|k| k.kind == "LabelStmt") {
        return draft_labels(node, ctx);
    }
    for stmt in node.inner() {
        draft_stmt(stmt, ctx)?;
    }
    Ok(())
}

/// A block with labels becomes a loop around a `match`: every label begins an arm, `goto` says which one is next,
/// and what runs to the end of an arm goes on with the arm after it.
fn draft_labels<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    let mut arms: Vec<Vec<N<'a>>> = vec![Vec::new()];
    let mut marks: Vec<N<'a>> = Vec::new();
    ctx.labels += 1;
    let (at, name) = (format!("__at_{}", ctx.labels), format!("'l{}", ctx.labels));
    let old = ctx.gotos.clone();
    for stmt in node.inner() {
        let mut stmt = *stmt;
        while stmt.kind == "LabelStmt" {
            arms.push(Vec::new());
            for key in [stmt.decl_id, stmt.name()] {
                ctx.gotos.insert(key, (at.clone(), name.clone(), arms.len() - 1));
            }
            marks.push(stmt);
            stmt = *stmt.inner().first().ok_or("empty LabelStmt")?;
        }
        arms.last_mut().ok_or("no arm")?.push(stmt);
    }
    // What stands before the first jump runs once, and its variables are there for all arms.
    let jumps = |n: N<'a>| crate::ast::walk(n).any(|k| match k.kind {
        "GotoStmt" => marks.iter().any(|m| m.decl_id == k.label),
        "IndirectGotoStmt" => true,
        _ => false,
    });
    let before = arms[0].iter().position(|s| jumps(s)).unwrap_or(arms[0].len());
    let rest = arms[0].split_off(before);
    for stmt in std::mem::replace(&mut arms[0], rest) {
        draft_stmt(stmt, ctx)?;
    }
    // A variable that a later arm uses too stands before the loop, and gets its value at its place.
    let mut early: Vec<&str> = Vec::new();
    for (i, arm) in arms.iter().enumerate() {
        for d in arm.iter().filter(|s| s.kind == "DeclStmt").flat_map(|s| s.inner()).filter(|d| matches!(d.kind, "VarDecl" | "DecompositionDecl")) {
            let used = arms[i + 1..].iter().flatten().any(|s| crate::ast::walk(s).any(|k| k.refers().is_some_and(|r| r.id == d.id)));
            if used && (d.kind != "VarDecl" || d.storage == "static") {
                return Err("goto around parts or a variable that stays".into());
            }
            if used {
                early.push(d.id);
            }
        }
    }
    let mut tables = Vec::new();
    for arm in &arms {
        let from = ctx.out.len();
        ctx.indent += 2;
        for stmt in arm {
            if stmt.kind != "DeclStmt" || !stmt.inner().iter().any(|d| early.contains(&d.id)) {
                draft_stmt(stmt, ctx)?;
                continue;
            }
            for d in stmt.inner() {
                let first = ctx.out.len();
                draft_local_var(d, &ident(d.name()), ctx)?;
                if !early.contains(&d.id) {
                    continue;
                }
                let line = ctx.out[first..].join(" ");
                ctx.out.truncate(first);
                let line = line.trim().trim_start_matches("let ").trim_start_matches("mut ").to_owned();
                let (var, value) = line.split_once(": ").ok_or("goto around a variable without a type")?;
                let (ty, value) = value.split_once(" = ").ok_or("goto around a variable without a type")?;
                tables.push(format!("let mut {var}: {ty} = {};", types::default_value_for(ty)));
                ctx.push(format!("{var} = {value}"));
            }
        }
        ctx.indent -= 2;
        let lines = ctx.out.split_off(from);
        tables.push(String::new());
        ctx.keep_arm(lines);
    }
    ctx.gotos = old;
    let lines = std::mem::take(&mut ctx.arms);
    let mine = lines.len() - arms.len();
    let (outer, mine) = { let mut l = lines; let m = l.split_off(mine); (l, m) };
    ctx.arms = outer;
    for t in tables.iter().filter(|t| !t.is_empty()) {
        ctx.push(t);
    }
    ctx.push(format!("let mut {at} = 0usize;"));
    ctx.push(format!("{name}: loop {{"));
    ctx.push(format!("    match {at} {{"));
    for (i, arm) in mine.into_iter().enumerate() {
        ctx.push(format!("        {i} => {{"));
        ctx.out.extend(arm);
        ctx.push("        }");
    }
    ctx.push(format!("        _ => break {name},"));
    ctx.push("    }");
    ctx.push(format!("    #[allow(unreachable_code)] {{ {at} += 1; }}"));
    ctx.push("}");
    Ok(())
}

pub fn draft_stmt<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    match node.kind {
        "NullStmt" => Ok(()),
        "AttributedStmt" => {
            let (stmt, attrs) = node.inner().split_last().ok_or("empty AttributedStmt")?;
            if attrs.iter().any(|a| !matches!(a.kind, "LikelyAttr" | "UnlikelyAttr" | "FallThroughAttr")) {
                return Err("unsupported statement attribute".into());
            }
            draft_stmt(stmt, ctx)
        }
        "CompoundStmt" => {
            ctx.push("{");
            ctx.indent += 1;
            draft_compound(node, ctx)?;
            ctx.indent -= 1;
            ctx.push("}");
            Ok(())
        }
        "DeclStmt" => {
            for decl in node.inner() {
                if decl.kind == "VarDecl" && !decl.name().is_empty() {
                    draft_local_var(decl, &ident(decl.name()), ctx)?;
                } else if decl.kind == "DecompositionDecl" {
                    draft_parts(decl, ctx)?;
                } else if matches!(decl.kind, "EnumDecl" | "CXXRecordDecl" | "RecordDecl" | "TypedefDecl" | "TypeAliasDecl") {
                    if matches!(decl.kind, "TypedefDecl" | "TypeAliasDecl") {
                        ctx.local_names.insert(decl.name().to_owned(), decl.plain_type().to_owned());
                    }
                    super::draft_local_type(decl, ctx);
                }
            }
            Ok(())
        }
        "ReturnStmt" => {
            if let Some(val) = node.inner().first() {
                let e = expr::draft_expr(own_local(val, ctx).unwrap_or(*val), ctx)?;
                let e = match &ctx.gives { Some(ty) => expr::address(&e, ty), None => e };
                let e = handed_over(val, &e, ctx).unwrap_or(e);
                if ctx.in_try {
                    ctx.push(format!("return Some({e});"));
                } else {
                    ctx.push(format!("return {e};"));
                }
            } else if ctx.in_try {
                ctx.push("return Some(());");
            } else if ctx.making {
                ctx.push(if ctx.me == "this" { "return this;".into() } else { format!("return unsafe {{ {}(this) }};", ctx.own("cpp_made")) });
            } else {
                ctx.push("return;");
            }
            Ok(())
        }
        "IfStmt" if let Some(label) = shared_label(node, ctx) => {
            ctx.labels += 1;
            let name = format!("'l{}", ctx.labels);
            ctx.joins.push((label, node, name.clone()));
            let at = ctx.out.len();
            ctx.push("{");
            ctx.indent += 1;
            let done = draft_stmt(node, ctx);
            ctx.indent -= 1;
            ctx.push("}");
            ctx.joins.pop();
            done?;
            name_if_used(ctx, at, &name);
            Ok(())
        }
        "IfStmt" => {
            let mut kids = node.inner();
            let scoped = node.has_init || node.has_var;
            if scoped {
                ctx.push("{");
                ctx.indent += 1;
                for _ in 0..(usize::from(node.has_init) + usize::from(node.has_var)) {
                    let (first,rest) = kids.split_first().ok_or("missing if initializer")?;
                    draft_stmt(first,ctx)?;
                    kids = rest;
                }
            }
            if kids.len() < 2 {
                return Err("malformed IfStmt".into());
            }
            let (cond, then_s, else_s) = (kids[0], kids[1], kids.get(2).copied());
            let c = expr::truth(cond, ctx)?;
            // `if constexpr`: a version of a template only has the way that it takes.
            let sure = match c.trim_matches(['(', ')', ' ']) { "true" => Some(Some(then_s)), "false" => Some(else_s), _ => None };
            match sure {
                Some(None) => ctx.push("{"),
                Some(Some(taken)) => {
                    ctx.push("{");
                    ctx.indent += 1;
                    draft_stmt(taken, ctx)?;
                    ctx.indent -= 1;
                }
                None => {
                    ctx.push(format!("if {c} {{"));
                    ctx.indent += 1;
                    draft_stmt(then_s, ctx)?;
                    ctx.indent -= 1;
                }
            }
            if let Some(es) = else_s.filter(|_| sure.is_none()) {
                ctx.push("} else {");
                ctx.indent += 1;
                draft_stmt(es, ctx)?;
                ctx.indent -= 1;
            }
            ctx.push("}");
            if scoped {
                ctx.indent -= 1;
                ctx.push("}");
            }
            Ok(())
        }
        "WhileStmt" => {
            let kids = node.inner();
            let [given @ .., body] = kids else { return Err("malformed WhileStmt".into()) };
            looped(ctx, |ctx| {
                match given {
                    [cond] => {
                        let c = expr::truth(cond, ctx)?;
                        ctx.push(format!("while {c} {{"));
                    }
                    // `while (T* p = next())` makes `p` again for every turn.
                    [made, cond] if node.has_var => {
                        ctx.push("loop {");
                        ctx.indent += 1;
                        draft_stmt(made, ctx)?;
                        let c = expr::truth(cond, ctx)?;
                        ctx.push(format!("if !({c}) {{ break; }}"));
                        ctx.indent -= 1;
                    }
                    _ => return Err("malformed WhileStmt".into()),
                }
                ctx.indent += 1;
                draft_stmt(body, ctx)?;
                ctx.indent -= 1;
                ctx.push("}");
                Ok(())
            })
        }
        "DoStmt" => {
            let [body, cond] = node.inner() else { return Err("malformed DoStmt".into()) };
            looped(ctx, |ctx| {
                ctx.push("loop {");
                ctx.indent += 1;
                before_the_step(body, ctx)?;
                let c = expr::truth(cond, ctx)?;
                ctx.push(format!("if !({c}) {{ break; }}"));
                ctx.indent -= 1;
                ctx.push("}");
                Ok(())
            })
        }
        "ForStmt" => {
            // What a loop does not say is there as an empty node.
            let [init, made, cond, step, body] = node.inner() else { return Err("malformed ForStmt".into()) };
            if !made.kind.is_empty() {
                return Err("for loop with a variable in its condition".into());
            }
            ctx.push("{");
            ctx.indent += 1;
            if !init.kind.is_empty() {
                draft_stmt(init, ctx)?;
            }
            looped(ctx, |ctx| {
                let c = if cond.kind.is_empty() { "true".into() } else { expr::truth(cond, ctx)? };
                ctx.push(if c == "true" { "loop {".into() } else { format!("while {c} {{") });
                ctx.indent += 1;
                if step.kind.is_empty() {
                    draft_stmt(body, ctx)?;
                } else {
                    before_the_step(body, ctx)?;
                    draft_stmt(step, ctx)?;
                }
                ctx.indent -= 1;
                ctx.push("}");
                Ok(())
            })?;
            ctx.indent -= 1;
            ctx.push("}");
            Ok(())
        }
        "CXXForRangeStmt" => draft_for_range(node, ctx),
        "CXXTryStmt" => super::dispatch::draft_try(node, ctx),
        "SwitchStmt" => draft_switch(node, ctx),
        "GotoStmt" => {
            let Some((at, name, arm)) = ctx.gotos.get(node.label) else {
                let join = ctx.joins.iter().rev().find(|j| j.0 == node.label && !ctx.following.contains(&j.0)).cloned();
                return if let Some((label, whole, name)) = join { draft_goto_next_door(label, whole, &name, ctx) } else { draft_far_goto(node.label, ctx) };
            };
            let line = format!("{{ {at} = {arm}; continue {name}; }}");
            ctx.push(line);
            Ok(())
        }
        "IndirectGotoStmt" => {
            let to = expr::draft_expr(node.inner().first().ok_or("empty IndirectGotoStmt")?, ctx)?;
            let mut loops: Vec<_> = ctx.gotos.values().map(|(at, name, _)| (at.clone(), name.clone())).collect();
            loops.sort();
            loops.dedup();
            let [(at, name)] = loops.as_slice() else { return Err("goto to a calculated label of several blocks".into()) };
            ctx.push(format!("{{ {at} = ({to}) as usize; continue {name}; }}"));
            Ok(())
        }
        "BreakStmt" => {
            let to = ctx.on_break.clone().ok_or("break out of a try block")?;
            ctx.push(format!("{to};"));
            Ok(())
        }
        "ContinueStmt" => {
            let to = ctx.on_continue.clone().ok_or("continue out of a try block")?;
            ctx.push(format!("{to};"));
            Ok(())
        }
        _ => {
            let e = expr::draft_effect(node, ctx)?;
            // What a call gives a place to stays where it is.
            let call = expr::bare(node);
            let whole = (matches!(call.kind, "CXXMemberCallExpr" | "CallExpr" | "CXXOperatorCallExpr") && call.category != "prvalue").then(|| e.strip_prefix("(*").and_then(|t| t.strip_suffix(')'))).flatten().filter(|t| {
                let mut depth = 0i32;
                t.chars().all(|c| { depth += match c { '(' => 1, ')' => -1, _ => 0 }; depth >= 0 }) && depth == 0 && t.ends_with(')')
            });
            ctx.push(format!("{};", whole.unwrap_or(&e)));
            Ok(())
        }
    }
}

/// `auto& [a, b] = x;`
fn draft_parts<'a>(decl: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    if decl.storage == "static" {
        return Err("parts of something that keeps its value".into());
    }
    ctx.labels += 1;
    let name = format!("__parts_{}", ctx.labels);
    draft_local_var(decl, &name, ctx)?;
    let pointer = types::held(decl.plain_type()).is_some() && !ctx.by_value.contains(decl.id);
    let whole = if pointer { format!("(*{name})") } else { name };
    ctx.parts.insert(decl.id, whole.clone());
    // `std::pair<bool, T&>`: the part is what it refers to.
    let said = types::strip_cv(super::known::said(decl).trim_end_matches(['&', ' ']));
    let refers: Vec<bool> = said.split_once('<').and_then(|(_, a)| a.strip_suffix('>')).map(|a| types::split_top(a, ",").iter().map(|t| t.trim().ends_with('&')).collect()).unwrap_or_default();
    let ty = types::map_cpp_type(super::known::said(decl).trim_end_matches(['&', ' ']), ctx);
    for (i, part) in decl.inner().iter().filter(|k| k.kind == "BindingDecl").enumerate() {
        let place = if types::parts(&ty).is_some() {
            if refers.get(i) == Some(&true) { format!("(*{whole}.{i})") } else { format!("{whole}.{i}") }
        } else if ty.starts_with('[') {
            format!("{whole}[{i}]")
        } else {
            let from = part.inner().first().filter(|k| crate::ast::walk(k).any(|k| k.refers().is_some_and(|r| r.id == decl.id)));
            expr::draft_expr(from.ok_or("parts of an object of a library")?, ctx)?
        };
        ctx.parts.insert(part.id, place);
    }
    Ok(())
}

fn draft_local_var<'a>(decl: N<'a>, name: &str, ctx: &mut Ctx<'a>) -> Result<(), String> {
    let name = name.to_owned();
    let said = super::known::said(decl);
    let ty = types::map_held(&said, ctx);
    // `T& x = place;` is a pointer to it. A value that nobody else holds stays a value.
    let held = types::held(&said).is_some();
    if !ctx.known.places.own.contains(decl.id) {
        ctx.locals.insert(decl.id, name.clone());
    }
    if decl.storage == "static" {
        // It keeps its value from one call to the next.
        let value = super::global_value(decl, &ty, Some(format!("{name}.room()")), ctx)?;
        let global = ctx.global();
        ctx.push(format!("static {name}: {global}<{ty}> = {global}::later();"));
        ctx.push(format!("{name}.start(|| {value});"));
        ctx.refs.insert(decl.id, format!("{name}.at()"));
        return Ok(());
    }
    if held && let Some(init) = decl.inner().iter().find(|k| !k.kind.ends_with("Attr") && k.kind != "BindingDecl") {
        let kept = crate::ast::walk(init).take_while(|k| matches!(k.kind, "ExprWithCleanups" | "ImplicitCastExpr" | "MaterializeTemporaryExpr")).any(|k| k.kind == "MaterializeTemporaryExpr");
        let val = expr::draft_value(init, ctx)?;
        if kept || init.category == "prvalue" {
            ctx.by_value.insert(decl.id);
            ctx.push(format!("let mut {name}: {} = {val};", types::map_cpp_type(said.trim_end_matches('&'), ctx)));
        } else {
            // `Config&` for `auto&`, where several classes have that name: Rust knows which one it is made from.
            let short = types::strip_cv(said.trim_end_matches(['&', ' ']));
            let unclear = expr::bare(*init).kind == "MemberExpr" && !short.contains([':', '<', ' ', '*']) && ctx.known.records(&short).iter().map(|n| n.id).collect::<std::collections::BTreeSet<_>>().len() > 1;
            let says = if unclear { String::new() } else { format!(": {ty}") };
            ctx.push(format!("let {name}{says} = {};", expr::address(&val, &said)));
        }
        return Ok(());
    }
    let is_const = types::is_fixed(&said);
    let mut_kw = if is_const { "" } else { "mut " };
    if !is_const {
        ctx.mut_locals.insert(name.clone());
    }
    // Clang appends alignment attributes as children even without an initializer.
    let mut alignment = 0u32;
    for attr in decl.inner().iter().filter(|k| k.kind == "AlignedAttr") {
        // `alignas(T)` does not say the number. No usual type needs more.
        let n = if attr.inner().is_empty() { Some(16) } else { attr.inner().first().and_then(|k| k.number()) }
            .and_then(|v| u32::try_from(v).ok())
            .filter(|n| *n == 0 || (n.is_power_of_two() && *n <= 1 << 29))
            .ok_or("unsupported local alignment")?;
        alignment = alignment.max(n);
    }
    let init = decl.inner().iter().find(|k| !k.kind.ends_with("Attr") && k.kind != "BindingDecl");
    if alignment != 0 {
        let val = match init {
            Some(k) => expr::draft_expr(k, ctx)?,
            None => types::default_value_for(&ty),
        };
        let wrapper = format!("__Aligned_{name}");
        ctx.push(format!("#[repr(align({alignment}))] struct {wrapper}<T>(T);"));
        ctx.push(format!("let {mut_kw}{name}: {wrapper}<{ty}> = {wrapper}({val});"));
        ctx.template_names.insert(decl.id, format!("{name}.0"));
    } else if let Some(init) = init {
        let versions = if expr::bare(*init).kind == "LambdaExpr" { super::templates::versions_of(expr::bare(*init)) } else { Vec::new() };
        if versions.len() > 1 {
            for (i, v) in versions.iter().enumerate() {
                let closure = super::templates::draft_closure_as(expr::bare(*init), Some(*v), ctx)?;
                ctx.push(format!("let {mut_kw}{name}_{i} = {closure};"));
                ctx.said_as.insert(v.id, format!("{name}_{i}"));
            }
            return Ok(());
        }
        if let Some(says) = Some(expr::bare(*init)).filter(|l| l.kind == "LambdaExpr").and_then(|l| super::templates::says(l, ctx)) {
            ctx.lambdas.insert(decl.id, says);
        }
        let at = format!("&raw mut {name}");
        let val = super::class::value_at(init, &said, at.clone(), ctx)?;
        if val.contains("cpp_with(") || val.contains("cpp_place(") {
            if val.contains(&format!("{at})")) {
                // The object is made where it stands. Until then nothing reads it.
                ctx.push(format!("let mut {name}: {ty} = unsafe {{ std::mem::MaybeUninit::zeroed().assume_init() }};"));
                ctx.push(format!("unsafe {{ {} }}", super::class::put(&at, &val, ctx)));
                return Ok(());
            }
        }
        if ty.starts_with(types::FUNCTION) && val.contains(&format!("= &raw const {name};")) {
            // It calls itself, so it has to have a place before it is made.
            ctx.push(format!("let mut {name}: {ty} = None;"));
            ctx.push(format!("{name} = {val};"));
        } else if ty == "_" || init.kind == "LambdaExpr" || said.contains("(lambda at ") {
            ctx.push(format!("let {mut_kw}{name} = {val};"));
        } else {
            if decl.constexpr && super::known::is_plain(&ty) && !ty.starts_with(['*', '[']) && !crate::ast::walk(init).any(|k| k.kind == "DeclRefExpr") {
                ctx.constants.insert(decl.id, format!("(({val}) as {ty})"));
            }
            ctx.push(format!("let {mut_kw}{name}: {ty} = {val};"));
        }
    } else {
        let def = types::default_value_for(&ty);
        ctx.push(format!("let {mut_kw}{name}: {ty} = {def};"));
    }
    Ok(())
}

/// Clang writes out what `for (x : list)` means: the list, its begin and end, the comparison, the step and `x`.
fn draft_for_range<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    let all: Vec<N<'a>> = node.inner().iter().filter(|k| !k.kind.is_empty()).copied().collect();
    let [made @ .., cond, step, var, body] = all.as_slice() else { return Err("malformed CXXForRangeStmt".into()) };
    if made.len() < 3 {
        return Err("range of a template".into());
    }
    ctx.push("{");
    ctx.indent += 1;
    for k in made {
        draft_stmt(k, ctx)?;
    }
    looped(ctx, |ctx| {
        let c = expr::truth(cond, ctx)?;
        ctx.push(format!("while {c} {{"));
        ctx.indent += 1;
        draft_stmt(var, ctx)?;
        before_the_step(body, ctx)?;
        draft_stmt(step, ctx)?;
        ctx.indent -= 1;
        ctx.push("}");
        Ok(())
    })?;
    ctx.indent -= 1;
    ctx.push("}");
    Ok(())
}

/// Puts a name before line `at` when a line after it uses that name.
fn name_if_used(ctx: &mut Ctx<'_>, at: usize, name: &str) {
    let used = |l: &String| l.match_indices(name).any(|(i, _)| !l[i + name.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_'));
    if ctx.out[at..].iter().any(used) {
        let line = &ctx.out[at];
        let start = line.len() - line.trim_start().len();
        ctx.out[at] = format!("{}{name}: {}", &line[..start], &line[start..]);
    }
}

/// Writes a loop, whose first line is the first that `write` adds. `break` and `continue` name
/// the loop they mean, since in Rust a `switch` or a block may stand between.
fn looped<'a>(ctx: &mut Ctx<'a>, write: impl FnOnce(&mut Ctx<'a>) -> Result<(), String>) -> Result<(), String> {
    ctx.labels += 1;
    let name = format!("'l{}", ctx.labels);
    let old = (ctx.on_break.replace(format!("break {name}")), ctx.on_continue.replace(format!("continue {name}")));
    let at = ctx.out.len();
    let done = write(ctx);
    (ctx.on_break, ctx.on_continue) = old;
    done?;
    name_if_used(ctx, at, &name);
    Ok(())
}

/// The body of a loop that does something after every turn, also after `continue`.
fn before_the_step<'a>(body: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    ctx.labels += 1;
    let name = format!("'l{}", ctx.labels);
    let old = ctx.on_continue.replace(format!("break {name}"));
    let at = ctx.out.len();
    ctx.push("{");
    ctx.indent += 1;
    let done = if body.kind == "CompoundStmt" { draft_compound(body, ctx) } else { draft_stmt(body, ctx) };
    ctx.indent -= 1;
    ctx.push("}");
    ctx.on_continue = old;
    done?;
    name_if_used(ctx, at, &name);
    Ok(())
}

/// What runs from a label on, wherever it stands, up to the end of the function. None when that goes through a loop.
fn from_label<'a>(at: N<'a>, label: &str) -> Option<Vec<N<'a>>> {
    fn bare(mut n: N<'_>) -> N<'_> {
        while n.kind == "LabelStmt" && let Some(k) = n.inner().first() { n = k }
        n
    }
    match at.kind {
        "LabelStmt" => if at.decl_id == label { Some(vec![bare(at)]) } else { from_label(at.inner().first()?, label) },
        "CompoundStmt" => at.inner().iter().enumerate().find_map(|(i, k)| {
            let mut all = from_label(k, label)?;
            all.extend(at.inner()[i + 1..].iter().map(|k| bare(k)));
            Some(all)
        }),
        "IfStmt" => at.inner().iter().find_map(|k| from_label(k, label)),
        _ => None,
    }
}

/// A label in one way of an `if` that another way of the same `if` jumps to.
fn shared_label<'a>(node: N<'a>, ctx: &Ctx<'a>) -> Option<&'a str> {
    let labels: Vec<&str> = crate::ast::walk(node).filter(|k| k.kind == "LabelStmt").map(|k| k.decl_id).collect();
    if labels.is_empty() {
        return None;
    }
    // One in a loop or a `switch` has no way from there to the end of the `if`.
    crate::ast::walk(node).filter(|k| k.kind == "GotoStmt").map(|k| k.label)
        .find(|l| labels.contains(l) && !ctx.gotos.contains_key(l) && !ctx.joins.iter().any(|j| j.0 == *l) && from_label(node, l).is_some())
}

/// `goto` from one way of an `if` into another: what runs from the label to the end of the `if` stands here once more.
fn draft_goto_next_door<'a>(label: &'a str, whole: N<'a>, name: &str, ctx: &mut Ctx<'a>) -> Result<(), String> {
    let all = from_label(whole, label).ok_or("goto into another block")?;
    ctx.following.push(label);
    ctx.push("{");
    ctx.indent += 1;
    let done = all.into_iter().try_for_each(|s| draft_stmt(s, ctx));
    ctx.push(format!("break {name};"));
    ctx.indent -= 1;
    ctx.push("}");
    ctx.following.pop();
    done
}

/// `goto` to a label in another block. What runs from there on until the function gives its result stands here once more.
fn draft_far_goto<'a>(label: &'a str, ctx: &mut Ctx<'a>) -> Result<(), String> {
    const WHY: &str = "goto into or out of another block";
    let mut all = ctx.whole_body.and_then(|b| from_label(b, label)).ok_or(WHY)?;
    let end = all.iter().position(|s| leaves(s)).ok_or(WHY)?;
    all.truncate(end + 1);
    if ctx.following.contains(&label) {
        return Err("goto back into another block".into());
    }
    ctx.following.push(label);
    ctx.push("{");
    ctx.indent += 1;
    let done = all.into_iter().try_for_each(|s| draft_stmt(s, ctx));
    ctx.indent -= 1;
    ctx.push("}");
    ctx.following.pop();
    done
}

/// The body of a function, which never gets to its end without a value when it has to give one.
pub fn draft_body<'a>(body: N<'a>, gives: bool, ctx: &mut Ctx<'a>) -> Result<(), String> {
    let around = ctx.whole_body.replace(body);
    let done = draft_compound(body, ctx);
    ctx.whole_body = around;
    done?;
    if gives && !leaves(body) {
        ctx.push("#[allow(unreachable_code)] { unreachable!() }");
    }
    Ok(())
}

/// True when nothing after the statement can run next.
pub fn leaves(node: N<'_>) -> bool {
    match node.kind {
        "BreakStmt" | "ReturnStmt" | "ContinueStmt" | "CXXThrowExpr" => true,
        "GotoStmt" | "IndirectGotoStmt" => true,
        // Rust sees an end after the loop that such a block becomes.
        "CompoundStmt" if node.inner().iter().any(|k| k.kind == "LabelStmt") => false,
        "CompoundStmt" | "ExprWithCleanups" | "AttributedStmt" => node.inner().last().is_some_and(|k| leaves(k)),
        "IfStmt" => {
            let kids = &node.inner()[(usize::from(node.has_init) + usize::from(node.has_var)).min(node.inner().len())..];
            matches!(kids, [_, yes, no] if leaves(yes) && leaves(no))
        }
        _ => false,
    }
}

/// The variable of the function itself in `return x;`. It is over then, so nothing is copied.
fn own_local<'a>(value: &N<'a>, ctx: &Ctx<'a>) -> Option<N<'a>> {
    let mut node = *value;
    while matches!(node.kind, "ExprWithCleanups" | "CXXConstructExpr" | "ImplicitCastExpr" | "ParenExpr") && let [inner] = node.inner() {
        node = *inner;
    }
    let of = node.refers().filter(|_| node.kind == "DeclRefExpr")?;
    let local = matches!(of.kind, "VarDecl" | "ParmVarDecl") && !ctx.refs.contains_key(of.id) && ctx.known.places.value(ctx.known.first(of.id)).is_none();
    let same = types::map_cpp_type(value.plain_type(), ctx) == types::map_cpp_type(of.plain_type(), ctx);
    (local && same && types::held(of.plain_type()).is_none()).then_some(node)
}

/// `return local;` where the function gives another type: C++ moves out of the local there too.
fn handed_over<'a>(value: &N<'a>, said: &str, ctx: &Ctx<'a>) -> Option<String> {
    let mut node = *value;
    while matches!(node.kind, "ExprWithCleanups" | "CXXConstructExpr" | "CXXBindTemporaryExpr" | "MaterializeTemporaryExpr" | "ImplicitCastExpr" | "ParenExpr") && let [inner] = node.inner() {
        node = *inner;
    }
    let of = node.refers().filter(|_| node.kind == "DeclRefExpr")?;
    let local = matches!(of.kind, "VarDecl" | "ParmVarDecl") && !ctx.refs.contains_key(of.id) && ctx.known.places.value(ctx.known.first(of.id)).is_none();
    let copied = format!("({}).clone()", crate::types::ident(of.name()));
    (local && types::held(of.plain_type()).is_none() && said.matches(&copied).count() == 1).then(|| said.replacen(&copied, &crate::types::ident(of.name()), 1))
}

/// `case (int)10L:`, where Clang does not say the number itself. A number alone is a pattern as it is.
fn number(node: N<'_>, ctx: &Ctx<'_>) -> Option<i128> {
    match (node.kind, node.inner()) {
        ("IntegerLiteral", _) => node.number(),
        ("ConstantExpr" | "ImplicitCastExpr" | "CStyleCastExpr" | "ParenExpr", [inner]) => number(inner, ctx),
        ("UnaryOperator", [inner]) if node.opcode == "-" => number(inner, ctx).map(|n| -n),
        ("UnaryOperator", [inner]) if node.opcode == "~" => number(inner, ctx).map(|n| !n),
        ("BinaryOperator", [a, b]) => {
            let (a, b) = (number(a, ctx)?, number(b, ctx)?);
            Some(match node.opcode {
                "+" => a + b, "-" => a - b, "*" => a * b, "|" => a | b, "&" => a & b, "^" => a ^ b,
                "<<" if (0..64).contains(&b) => a << b, ">>" if (0..64).contains(&b) => a >> b,
                "/" if b != 0 => a / b, "%" if b != 0 => a % b,
                _ => return None,
            })
        }
        ("DeclRefExpr", _) => ctx.known.places.numbers_of.get(node.refers()?.id).copied(),
        _ => None,
    }
}

fn draft_switch<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    let mut kids = node.inner();
    let made = usize::from(node.has_init) + usize::from(node.has_var);
    if made > 0 {
        ctx.push("{");
        ctx.indent += 1;
        for _ in 0..made {
            let (first, rest) = kids.split_first().ok_or("missing switch initializer")?;
            draft_stmt(first, ctx)?;
            kids = rest;
        }
    }
    let [value, body] = kids else { return Err("malformed SwitchStmt".into()) };
    let value = expr::draft_expr(value, ctx)?;

    // Clang nests just the first statement under a label. Its siblings
    // still belong to this arm up to the next label.
    struct Arm<'a> { patterns: Vec<String>, default: bool, body: Vec<N<'a>> }
    let mut arms: Vec<Arm<'a>> = Vec::new();
    for k in body.inner() {
        let mut k = *k;
        // `using Kind = Options::Kind;` in front of the first label.
        if arms.is_empty() && k.kind == "DeclStmt" && k.inner().iter().all(|d| matches!(d.kind, "TypedefDecl" | "TypeAliasDecl" | "UsingDecl" | "UsingEnumDecl")) {
            draft_stmt(k, ctx)?;
            continue;
        }
        if !matches!(k.kind, "CaseStmt" | "DefaultStmt") {
            arms.last_mut().ok_or("unsupported switch label")?.body.push(k);
            continue;
        }
        let mut arm = Arm { patterns: vec![], default: false, body: vec![] };
        loop {
            match (k.kind, k.inner()) {
                ("CaseStmt", [pattern, next]) => {
                    // Only names of constants can stand in a pattern, and nothing calculated.
                    let named = crate::ast::walk(*pattern).any(|k| k.kind == "DeclRefExpr" && k.refers().is_some_and(|r| r.kind == "VarDecl" || !ctx.known.places.own.contains(r.id)));
                    arm.patterns.push(match pattern.value {
                        Some(v) if named => v.to_owned(),
                        None if !matches!(pattern.kind, "DeclRefExpr") && !matches!(expr::bare(*pattern).kind, "DeclRefExpr") && let Some(v) = number(*pattern, ctx) => v.to_string(),
                        None if named => return Err("switch label whose number is not known".into()),
                        _ => expr::draft_expr(pattern, ctx)?,
                    });
                    k = *next;
                }
                ("DefaultStmt", [next]) => {
                    arm.default = true;
                    k = *next;
                }
                ("CaseStmt" | "DefaultStmt", _) => return Err("unsupported switch case range".into()),
                _ => break,
            }
        }
        arm.body.push(k);
        arms.push(arm);
    }

    ctx.labels += 1;
    let name = format!("'l{}", ctx.labels);
    let old = ctx.on_break.replace(format!("break {name}"));
    let at = ctx.out.len();
    ctx.push("{");
    ctx.push(format!("match {value} {{"));
    ctx.indent += 1;
    // `_` takes everything that is left, so it has to be the last.
    let order = (0..arms.len()).filter(|i| !arms[*i].default).chain((0..arms.len()).filter(|i| arms[*i].default));
    let written = order.into_iter().try_for_each(|first| -> Result<(), String> {
        ctx.push(if arms[first].default { "_ => {".into() } else { format!("{} => {{", arms[first].patterns.join(" | ")) });
        ctx.indent += 1;
        // Without a `break` the next arms run too.
        'arm: for arm in &arms[first..] {
            for stmt in &arm.body {
                if stmt.kind != "BreakStmt" {
                    draft_stmt(stmt, ctx)?;
                }
                if leaves(stmt) {
                    break 'arm; // what stands after it cannot run
                }
            }
        }
        ctx.indent -= 1;
        ctx.push("}");
        Ok(())
    });
    ctx.on_break = old;
    written?;
    if !arms.iter().any(|a| a.default) {
        ctx.push("_ => {}");
    }
    ctx.indent -= 1;
    ctx.push("}");
    ctx.push("}");
    name_if_used(ctx, at, &name);
    if ctx.out[at].trim() == "{" {
        // Nothing leaves it from the inside, so the block is not needed.
        ctx.out.pop();
        ctx.out.remove(at);
    }
    if made > 0 {
        ctx.indent -= 1;
        ctx.push("}");
    }
    Ok(())
}
