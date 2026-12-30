//! C++ statement lowering for `draft_cpp`.
use super::{Ctx, expr, types};
use crate::ast::N;
use crate::types::ident;

pub fn draft_compound<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    for stmt in node.inner() {
        draft_stmt(stmt, ctx)?;
    }
    Ok(())
}

pub fn draft_stmt<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    match node.kind {
        "NullStmt" => Ok(()),
        "AttributedStmt" => {
            let (stmt, attrs) = node.inner().split_last().ok_or("empty AttributedStmt")?;
            if attrs.iter().any(|a| !matches!(a.kind, "LikelyAttr" | "UnlikelyAttr")) {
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
                    draft_local_var(decl, ctx)?;
                } else if matches!(decl.kind, "EnumDecl" | "CXXRecordDecl" | "RecordDecl" | "TypedefDecl" | "TypeAliasDecl") {
                    super::draft_local_type(decl, ctx);
                }
            }
            Ok(())
        }
        "ReturnStmt" => {
            if let Some(val) = node.inner().first() {
                let e = expr::draft_expr(val, ctx)?;
                if ctx.in_throwing_fn {
                    ctx.push(format!("return Ok({e});"));
                } else {
                    ctx.push(format!("return {e};"));
                }
            } else if ctx.in_throwing_fn {
                ctx.push("return Ok(());");
            } else {
                ctx.push("return;");
            }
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
            let c = expr::draft_expr(cond, ctx)?;
            ctx.push(format!("if {c} {{"));
            ctx.indent += 1;
            draft_stmt(then_s, ctx)?;
            ctx.indent -= 1;
            if let Some(es) = else_s {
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
            if kids.len() < 2 {
                return Err("malformed WhileStmt".into());
            }
            let c = expr::draft_expr(kids[0], ctx)?;
            ctx.push(format!("while {c} {{"));
            ctx.indent += 1;
            draft_stmt(kids[1], ctx)?;
            ctx.indent -= 1;
            ctx.push("}");
            Ok(())
        }
        "DoStmt" => {
            let kids = node.inner();
            if kids.len() < 2 {
                return Err("malformed DoStmt".into());
            }
            let c = expr::draft_expr(kids[1], ctx)?;
            ctx.push("loop {");
            ctx.indent += 1;
            draft_stmt(kids[0], ctx)?;
            ctx.push(format!("if !({c}) {{ break; }}"));
            ctx.indent -= 1;
            ctx.push("}");
            Ok(())
        }
        "ForStmt" => {
            // clang ForStmt layout: [init, condVar, cond, inc, body] (null slots skipped as empty nodes).
            let kids = node.inner();
            let body = kids.last().copied().ok_or("empty ForStmt")?;
            let init = kids.first().copied().filter(|k| !k.kind.is_empty());
            let cond = kids.iter().rev().skip(2).find(|k| !k.kind.is_empty() && k.kind != "DeclStmt");
            let inc = kids.iter().rev().nth(1).copied().filter(|k| !k.kind.is_empty());
            ctx.push("{");
            ctx.indent += 1;
            if let Some(i) = init
                && !std::ptr::eq(i, body)
            {
                draft_stmt(i, ctx)?;
            }
            let cond_rs = match cond {
                Some(c) if !std::ptr::eq(*c, body) => expr::draft_expr(c, ctx)?,
                _ => "true".into(),
            };
            ctx.push(format!("while {cond_rs} {{"));
            ctx.indent += 1;
            draft_stmt(body, ctx)?;
            if let Some(step) = inc
                && !std::ptr::eq(step, body)
            {
                draft_stmt(step, ctx)?;
            }
            ctx.indent -= 1;
            ctx.push("}");
            ctx.indent -= 1;
            ctx.push("}");
            Ok(())
        }
        "CXXForRangeStmt" => draft_for_range(node, ctx),
        "CXXTryStmt" => super::dispatch::draft_try(node, ctx),
        "SwitchStmt" => draft_switch(node, ctx),
        "BreakStmt" => {
            ctx.push("break;");
            Ok(())
        }
        "ContinueStmt" => {
            ctx.push("continue;");
            Ok(())
        }
        _ => {
            let e = expr::draft_expr(node, ctx)?;
            ctx.push(format!("{e};"));
            Ok(())
        }
    }
}

fn draft_local_var<'a>(decl: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    let raw = decl.name();
    let name = ident(raw);
    let ty = types::map_cpp_type(decl.plain_type(), ctx);
    let is_const = types::is_const_qualified(decl.plain_type()) && !decl.plain_type().contains('&');
    let mut_kw = if is_const { "" } else { "mut " };
    if !is_const {
        ctx.mut_locals.insert(name.clone());
    }
    // Clang appends alignment attributes as children even without an initializer.
    let mut alignment = 0u32;
    for attr in decl.inner().iter().filter(|k| k.kind == "AlignedAttr") {
        let n = attr.inner().first().and_then(|k| k.number())
            .and_then(|v| u32::try_from(v).ok())
            .filter(|n| *n == 0 || (n.is_power_of_two() && *n <= 1 << 29))
            .ok_or("unsupported local alignment")?;
        alignment = alignment.max(n);
    }
    let init = decl.inner().iter().find(|k| k.kind != "AlignedAttr");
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
        let val = expr::draft_expr(init, ctx)?;
        if ty == "_" || init.kind == "LambdaExpr" || ty.starts_with("(lambda at ") {
            ctx.push(format!("let {mut_kw}{name} = {val};"));
        } else {
            ctx.push(format!("let {mut_kw}{name}: {ty} = {val};"));
        }
    } else {
        let def = types::default_value_for(&ty);
        ctx.push(format!("let {mut_kw}{name}: {ty} = {def};"));
    }
    Ok(())
}

fn draft_for_range<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    // Extract loop variable name and range expression from clang's `CXXForRangeStmt`.
    let mut var_name = String::from("item");
    let mut range_expr = String::from("[]");
    let body = node.inner().iter().rev().find(|k| k.kind == "CompoundStmt").copied()
        .or_else(|| node.inner().last().copied())
        .ok_or("empty CXXForRangeStmt")?;
    for k in node.inner() {
        if k.kind == "DeclStmt" {
            if let Some(vd) = k.inner().first().filter(|d| d.kind == "VarDecl") {
                if vd.name().starts_with("__range") {
                    if let Some(init) = vd.inner().first() {
                        range_expr = expr::draft_expr(init, ctx)?;
                    }
                } else if !vd.name().starts_with("__begin") && !vd.name().starts_with("__end") && !vd.name().is_empty() {
                    var_name = ident(vd.name());
                }
            }
        }
    }
    ctx.push(format!("for {var_name} in {range_expr} {{"));
    ctx.indent += 1;
    draft_stmt(body, ctx)?;
    ctx.indent -= 1;
    ctx.push("}");
    Ok(())
}

fn draft_switch<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    let kids = node.inner();
    if kids.len() < 2 {
        return Err("malformed SwitchStmt".into());
    }
    let scrut = expr::draft_expr(kids[0], ctx)?;
    let body = kids[1];
    ctx.push(format!("match {scrut} {{"));
    ctx.indent += 1;
    let mut has_default = false;
    let mut statements = body.inner().iter().peekable();
    while let Some(k) = statements.next() {
        let mut k = *k;
        let mut patterns = Vec::new();
        while k.kind == "CaseStmt" && k.inner().len() == 2 {
            patterns.push(expr::draft_expr(k.inner()[0], ctx)?);
            k = k.inner()[1];
        }
        match k.kind {
            "DefaultStmt" if !k.inner().is_empty() => {
                has_default = true;
                ctx.push("_ => {");
                ctx.indent += 1;
                k = k.inner()[0];
            }
            "CaseStmt" => return Err("unsupported switch case range".into()),
            _ if !patterns.is_empty() => {
                ctx.push(format!("{} => {{", patterns.join(" | ")));
                ctx.indent += 1;
            }
            _ => return Err("unsupported switch label".into()),
        }
        // Clang nests just the first statement under a label. Its siblings
        // still belong to this arm up to the next label.
        let mut stmt = k;
        loop {
            if stmt.kind != "BreakStmt" {
                draft_stmt(stmt, ctx)?;
            }
            if let Some(next) = statements.next_if(|s| !matches!(s.kind, "CaseStmt" | "DefaultStmt")) {
                stmt = *next;
            } else {
                break;
            }
        }
        ctx.indent -= 1;
        ctx.push("}");
    }
    if !has_default {
        ctx.push("_ => {}");
    }
    ctx.indent -= 1;
    ctx.push("}");
    Ok(())
}
