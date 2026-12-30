//! Phase 4: Concrete C++ template instantiations and lambda expressions.
use super::{Ctx, class, draft_free_fn, stmt, types};
use crate::ast::{N, walk};
use crate::types::ident;

fn is_concrete_fn_spec(spec: N<'_>) -> bool {
    !spec.mangled.is_empty()
        && spec.inner().iter().any(|c| c.kind == "CompoundStmt")
}

/// Each version of a class template has its own name, the one that `Box<int>` gets where it is used.
fn spec_name(node: N<'_>) -> String {
    fn arguments(n: N<'_>, out: &mut Vec<String>) {
        for a in n.inner().iter().filter(|a| a.kind == "TemplateArgument") {
            match a.value {
                Some(v) => out.push(v.to_owned()),
                None if !a.plain_type().is_empty() => out.push(a.plain_type().to_owned()),
                None => arguments(a, out),
            }
        }
    }
    let mut all = Vec::new();
    arguments(node, &mut all);
    format!("{}_{}", ident(node.name()), types::mangle_template_type(&all.join(", ")))
}

/// Pre-indexes concrete template instantiations emitted by clang++ so call sites resolve directly to Rust names.
pub fn index_instantiations<'a>(root: N<'a>, ctx: &mut Ctx<'a>) {
    for node in walk(root) {
        if node.kind == "FunctionTemplateDecl" {
            let base = node.name();
            for spec in node.inner().iter().filter(|k| k.kind == "FunctionDecl" && is_concrete_fn_spec(k)) {
                let sig = types::mangle_template_type(spec.plain_type());
                let name = format!("{}_{sig}", ident(base));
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
    for spec in node.inner().iter().filter(|k| k.kind == "ClassTemplateSpecializationDecl" && k.complete) {
        draft_class_spec(spec, ctx);
    }
}

pub fn draft_class_spec<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let name = ctx.template_names.get(node.id).cloned().unwrap_or_else(|| spec_name(node));
    class::draft_class_as(node, &name, ctx);
}

/// Lowers every concrete function specialization under a `FunctionTemplateDecl`.
pub fn draft_fn_template<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let base = node.name();
    for spec in node.inner().iter().filter(|k| k.kind == "FunctionDecl" && is_concrete_fn_spec(k)) {
        let fallback = format!("{}_{}", ident(base), types::mangle_template_type(spec.plain_type()));
        let name = ctx.template_names.get(spec.id).cloned().unwrap_or(fallback);
        if ctx.emitted.insert(format!("fn:{name}")) {
            draft_free_fn(spec, Some(&name), ctx);
        }
    }
}

/// Lowers a C++ `LambdaExpr` into a Rust closure.
pub fn draft_lambda<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    // Clang places the lambda's `CXXRecordDecl` (with `operator()`) as the first child of `LambdaExpr`.
    let record = node.inner().iter().find(|k| k.kind == "CXXRecordDecl")
        .ok_or("LambdaExpr missing closure CXXRecordDecl")?;
    let op = record.inner().iter().find(|k| matches!(k.kind, "CXXMethodDecl" | "FunctionTemplateDecl") && k.name() == "operator()")
        .ok_or("LambdaExpr missing operator()")?;
    let call_op = if op.kind == "FunctionTemplateDecl" {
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
    for (idx, p) in call_op.inner().iter().filter(|k| k.kind == "ParmVarDecl").enumerate() {
        let pname = if p.name().is_empty() { format!("p{idx}") } else { ident(p.name()) };
        let pty = types::map_cpp_type(p.plain_type(), ctx);
        if p.plain_type().contains("auto") {
            params.push(pname);
        } else {
            params.push(format!("{pname}: {pty}"));
        }
    }

    let mut bctx = ctx.child();
    bctx.indent = 0;
    bctx.ref_locals = ctx.ref_locals.clone();
    bctx.mut_locals = ctx.mut_locals.clone();
    bctx.bases = ctx.bases.clone();
    bctx.virtuals = ctx.virtuals.clone();
    bctx.template_names = ctx.template_names.clone();
    stmt::draft_compound(body, &mut bctx)?;
    let flat_body = bctx.out.iter().map(|s| s.trim()).collect::<Vec<_>>().join(" ");
    Ok(format!("move |{}| {{ {flat_body} }}", params.join(", ")))
}
