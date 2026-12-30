//! Phase 4: Explicit C++ vtable generation for virtual dispatch and `try`/`catch` lowering.
use super::{Ctx, stmt, types};
use crate::ast::N;
use crate::types::ident;

#[derive(Debug, Clone)]
pub struct VirtualMethod {
    pub name: String,
    pub fn_ptr_ty: String,
    pub is_const: bool,
    pub is_pure: bool,
}

/// Collects virtual methods declared directly on `class_node`.
pub fn collect_virtual_methods<'a>(class_node: N<'a>, ctx: &Ctx<'a>) -> Vec<VirtualMethod> {
    let mut out = Vec::new();
    for k in class_node.inner() {
        if k.kind == "CXXMethodDecl" && (k.is_virtual || k.is_pure || k.is_override) && !k.name().starts_with("operator") {
            let ret_raw = crate::compare_cpp::split_fn_signature(k.plain_type())
                .map(|(r, _)| r)
                .unwrap_or("void");
            let ret_ty = types::map_cpp_type(ret_raw, ctx);
            let is_c = k.is_const || k.plain_type().trim_end().ends_with(") const");
            let mut arg_tys = vec![if is_c { "*const ()".to_owned() } else { "*mut ()".to_owned() }];
            for p in k.inner().iter().filter(|c| c.kind == "ParmVarDecl") {
                arg_tys.push(types::map_cpp_type(p.plain_type(), ctx));
            }
            let fn_ptr_ty = if ret_ty == "()" {
                format!("Option<unsafe extern \"C\" fn({})>", arg_tys.join(", "))
            } else {
                format!("Option<unsafe extern \"C\" fn({}) -> {ret_ty}>", arg_tys.join(", "))
            };
            out.push(VirtualMethod {
                name: ident(k.name()),
                fn_ptr_ty,
                is_const: is_c,
                is_pure: k.is_pure,
            });
        }
    }
    out
}

/// Emits an explicit `#[repr(C)]` vtable struct matching C++ single-vptr layout.
pub fn emit_vtable_struct(class_name: &str, methods: &[VirtualMethod], ctx: &mut Ctx<'_>) {
    ctx.push("#[repr(C)]");
    ctx.push("#[derive(Debug, Clone, Copy)]");
    ctx.push(format!("pub struct {class_name}VTable {{"));
    ctx.indent += 1;
    for m in methods {
        ctx.push(format!("pub {}: {},", m.name, m.fn_ptr_ty));
    }
    ctx.indent -= 1;
    ctx.push("}");
    ctx.push("");
}

/// Lowers a C++ `CXXTryStmt` into an explicit closure returning `Result<_, String>` matched by `catch` arms.
pub fn draft_try<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    let kids = node.inner();
    let try_body = kids.first().copied().ok_or("empty CXXTryStmt")?;
    let mut tctx = ctx.child();
    tctx.indent = ctx.indent + 1;
    tctx.ref_locals = ctx.ref_locals.clone();
    tctx.mut_locals = ctx.mut_locals.clone();
    tctx.in_throwing_fn = true;
    tctx.current_class = ctx.current_class.clone();
    tctx.bases = ctx.bases.clone();
    tctx.virtuals = ctx.virtuals.clone();
    tctx.template_names = ctx.template_names.clone();
    stmt::draft_stmt(try_body, &mut tctx)?;

    ctx.push("let __try_res: Result<_, String> = (|| {");
    ctx.out.extend(tctx.out);
    ctx.push("})();");
    ctx.push("match __try_res {");
    ctx.indent += 1;
    ctx.push("Ok(__v) => return Ok(__v),");
    if let Some(catch) = kids.iter().skip(1).find(|k| k.kind == "CXXCatchStmt") {
        let catch_body = catch.inner().last().copied().ok_or("empty CXXCatchStmt")?;
        ctx.push("Err(__cpp_err) => {");
        ctx.indent += 1;
        stmt::draft_stmt(catch_body, ctx)?;
        ctx.indent -= 1;
        ctx.push("}");
    } else {
        ctx.push("Err(__cpp_err) => return Err(__cpp_err),");
    }
    ctx.indent -= 1;
    ctx.push("}");
    Ok(())
}
