//! Phase 3: C++ classes, fields, methods, constructors, destructors (`Drop`), operators, and `new`/`delete`.
use super::{Ctx, dispatch, expr, fn_has_throw, stmt, types};
use crate::ast::N;
use crate::types::ident;

fn operator_method_name(raw: &str) -> String {
    match raw.trim() {
        "operator+" => "op_add".into(),
        "operator-" => "op_sub".into(),
        "operator*" => "op_mul".into(),
        "operator/" => "op_div".into(),
        "operator%" => "op_rem".into(),
        "operator==" => "op_eq".into(),
        "operator!=" => "op_ne".into(),
        "operator<" => "op_lt".into(),
        "operator<=" => "op_le".into(),
        "operator>" => "op_gt".into(),
        "operator>=" => "op_ge".into(),
        "operator+=" => "op_add_assign".into(),
        "operator-=" => "op_sub_assign".into(),
        "operator*=" => "op_mul_assign".into(),
        "operator/=" => "op_div_assign".into(),
        "operator[]" => "op_index".into(),
        "operator()" => "op_call".into(),
        "operator&" => "op_bitand".into(),
        "operator|" => "op_bitor".into(),
        "operator^" => "op_bitxor".into(),
        "operator<<" => "op_shl".into(),
        "operator>>" => "op_shr".into(),
        other => ident(&other.replace(' ', "_").replace("operator", "op_")),
    }
}

pub fn draft_class<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let raw_name = node.name();
    draft_class_as(node, raw_name, ctx);
}

pub fn draft_class_as<'a>(node: N<'a>, rust_raw_name: &str, ctx: &mut Ctx<'a>) {
    let name = ident(rust_raw_name);
    if !ctx.emitted.insert(format!("class:{name}")) {
        return;
    }

    // Collect base classes and virtual methods (Phase 4).
    let base_names: Vec<String> = node
        .bases()
        .iter()
        .filter_map(|b| {
            let ty = b.plain_type();
            if ty.is_empty() { None } else { Some(types::map_cpp_type(ty, ctx)) }
        })
        .collect();
    if !base_names.is_empty() {
        ctx.bases.insert(name.clone(), base_names.clone());
    }

    let vmethods = dispatch::collect_virtual_methods(node, ctx);
    let has_own_vtable = !vmethods.is_empty();
    let base_has_vtable = base_names.iter().any(|b| ctx.virtuals.contains_key(b.rsplit("::").next().unwrap_or(b)));
    if has_own_vtable {
        ctx.virtuals.insert(name.clone(), vmethods.clone());
        dispatch::emit_vtable_struct(&name, &vmethods, ctx);
    }

    // Emit struct definition.
    let mut fields: Vec<(String, String)> = Vec::new();
    if has_own_vtable && !base_has_vtable {
        fields.push(("vptr".into(), format!("*const {name}VTable")));
    }
    for b in &base_names {
        let bfield = format!("base_{}", b.rsplit("::").next().unwrap_or(b));
        fields.push((bfield, b.clone()));
    }
    for k in node.inner() {
        if k.kind == "FieldDecl" && !k.name().is_empty() {
            let fname = ident(k.name());
            let fty = types::map_cpp_type(k.plain_type(), ctx);
            fields.push((fname, fty));
        }
    }

    ctx.push("#[repr(C)]");
    if !has_own_vtable && !base_has_vtable {
        ctx.push("#[derive(Debug, Clone, Default)]");
    } else {
        ctx.push("#[derive(Debug, Clone)]");
    }
    if fields.is_empty() {
        ctx.push(format!("pub struct {name};"));
    } else {
        ctx.push(format!("pub struct {name} {{"));
        ctx.indent += 1;
        for (fname, fty) in &fields {
            ctx.push(format!("pub {fname}: {fty},"));
        }
        ctx.indent -= 1;
        ctx.push("}");
    }
    ctx.push("");

    // Emit base-class accessor helpers (and Deref/DerefMut for single inheritance so `self.base_field` works directly).
    if !base_names.is_empty() {
        ctx.push(format!("impl {name} {{"));
        ctx.indent += 1;
        for b in &base_names {
            let short = b.rsplit("::").next().unwrap_or(b);
            let bfield = format!("base_{short}");
            ctx.push(format!("pub fn as_{short}(&self) -> &{b} {{ &self.{bfield} }}"));
            ctx.push(format!("pub fn as_{short}_mut(&mut self) -> &mut {b} {{ &mut self.{bfield} }}"));
        }
        ctx.indent -= 1;
        ctx.push("}");
        if base_names.len() == 1 {
            let b = &base_names[0];
            let short = b.rsplit("::").next().unwrap_or(b);
            let bfield = format!("base_{short}");
            ctx.push(format!("impl std::ops::Deref for {name} {{ type Target = {b}; fn deref(&self) -> &Self::Target {{ &self.{bfield} }} }}"));
            ctx.push(format!("impl std::ops::DerefMut for {name} {{ fn deref_mut(&mut self) -> &mut Self::Target {{ &mut self.{bfield} }} }}"));
        }
        ctx.push("");
    }

    // Emit methods, constructors, and destructors.
    let mut ctor_index = 0usize;
    let mut dtor_node: Option<N<'a>> = None;
    let mut method_lines: Vec<String> = Vec::new();

    for k in node.inner() {
        if k.is_implicit || k.is_deleted {
            continue;
        }
        match k.kind {
            "CXXConstructorDecl" => {
                if let Some(lines) = draft_ctor(k, &name, &fields, ctor_index, has_own_vtable, ctx) {
                    method_lines.extend(lines);
                    ctor_index += 1;
                }
            }
            "CXXDestructorDecl" => {
                if k.inner().iter().any(|c| c.kind == "CompoundStmt") {
                    dtor_node = Some(*k);
                }
            }
            "CXXMethodDecl" => {
                if k.inner().iter().any(|c| c.kind == "CompoundStmt") {
                    if let Some(lines) = draft_method(k, &name, ctx) {
                        method_lines.extend(lines);
                    }
                }
            }
            _ => {}
        }
    }

    if !method_lines.is_empty() {
        ctx.push(format!("impl {name} {{"));
        ctx.out.extend(method_lines);
        ctx.push("}");
        ctx.push("");
    }

    if let Some(dtor) = dtor_node {
        draft_dtor(dtor, &name, ctx);
    }

    ctx.drafted.push(rust_raw_name.to_owned());
}

fn draft_ctor<'a>(
    node: N<'a>,
    class_name: &str,
    fields: &[(String, String)],
    ctor_index: usize,
    has_vtable: bool,
    ctx: &mut Ctx<'a>,
) -> Option<Vec<String>> {
    let fn_name = if ctor_index == 0 { "new".to_owned() } else { format!("new_{ctor_index}") };
    let saved = ctx.enter_fn_scope(Some(class_name.to_owned()), false, false);
    let mut params = Vec::new();
    for (idx, p) in node.inner().iter().filter(|k| k.kind == "ParmVarDecl").enumerate() {
        let pname = if p.name().is_empty() { format!("p{idx}") } else { ident(p.name()) };
        let (pty, is_ref, _) = types::map_cpp_param(p.plain_type(), ctx);
        if is_ref {
            ctx.ref_locals.insert(pname.clone());
        }
        params.push(format!("{pname}: {pty}"));
    }

    // Map ctor member initializer expressions by field name (clang places `CXXCtorInitializer` in `inner()`).
    let mut inits = std::collections::HashMap::new();
    for ci in node.ctor_inits().iter().chain(node.inner().iter().filter(|k| k.kind == "CXXCtorInitializer")) {
        let field_name = ci
            .part("anyInit")
            .first()
            .map(|f| f.name())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| ci.name());
        if let Some(val) = ci.inner().first()
            && !field_name.is_empty()
        {
            if let Ok(rs) = expr::draft_expr(val, ctx) {
                inits.insert(ident(field_name), rs);
            }
        }
    }

    let mut out = Vec::new();
    let pad = "    ".repeat(ctx.indent + 1);
    out.push(format!("{pad}pub fn {fn_name}({}) -> Self {{", params.join(", ")));
    out.push(format!("{pad}    let mut this = Self {{"));
    for (fname, fty) in fields {
        let val = if fname == "vptr" && has_vtable {
            "std::ptr::null()".to_owned()
        } else if let Some(expr_rs) = inits.get(fname) {
            expr_rs.clone()
        } else {
            types::default_value_for(fty)
        };
        out.push(format!("{pad}        {fname}: {val},"));
    }
    out.push(format!("{pad}    }};"));

    if let Some(body) = node.inner().iter().find(|k| k.kind == "CompoundStmt")
        && !body.inner().is_empty()
    {
        let mut bctx = Ctx::new();
        bctx.indent = ctx.indent + 2;
        bctx.ref_locals = ctx.ref_locals.clone();
        bctx.current_class = Some(class_name.to_owned());
        if stmt::draft_compound(body, &mut bctx).is_ok() {
            for line in bctx.out {
                out.push(line.replace("self.", "this."));
            }
        }
    }
    out.push(format!("{pad}    this"));
    out.push(format!("{pad}}}"));
    ctx.leave_fn_scope(saved);
    Some(out)
}

fn draft_dtor<'a>(node: N<'a>, class_name: &str, ctx: &mut Ctx<'a>) {
    let body = match node.inner().iter().find(|k| k.kind == "CompoundStmt") {
        Some(b) => *b,
        None => return,
    };
    let saved = ctx.enter_fn_scope(Some(class_name.to_owned()), false, false);
    let mut bctx = Ctx::new();
    bctx.indent = ctx.indent + 2;
    bctx.current_class = Some(class_name.to_owned());
    match stmt::draft_compound(body, &mut bctx) {
        Ok(()) => {
            ctx.push(format!("impl Drop for {class_name} {{"));
            ctx.push("    fn drop(&mut self) {");
            ctx.out.extend(bctx.out);
            ctx.push("    }");
            ctx.push("}");
            ctx.push("");
        }
        Err(reason) => ctx.deferred.push((format!("{class_name}::~{class_name}"), reason)),
    }
    ctx.leave_fn_scope(saved);
}

fn draft_method<'a>(node: N<'a>, class_name: &str, ctx: &mut Ctx<'a>) -> Option<Vec<String>> {
    let raw_name = node.name();
    let fn_name = if raw_name.starts_with("operator") {
        operator_method_name(raw_name)
    } else {
        ident(raw_name)
    };
    let body = node.inner().iter().find(|k| k.kind == "CompoundStmt")?;
    let is_static = node.is_static || node.storage == "static";
    let is_const = node.is_const || node.plain_type().trim_end().ends_with(") const");
    let throwing = fn_has_throw(body);
    let ret_raw = crate::compare_cpp::split_fn_signature(node.plain_type())
        .map(|(r, _)| r)
        .unwrap_or("void");
    let ret_base = types::map_cpp_type(ret_raw, ctx);
    let is_void = ret_base == "()";
    let ret_ty = if throwing { format!("Result<{ret_base}, String>") } else { ret_base.clone() };

    let saved = ctx.enter_fn_scope(Some(class_name.to_owned()), is_const, throwing);
    let mut params = Vec::new();
    if !is_static {
        params.push(if is_const { "&self".to_owned() } else { "&mut self".to_owned() });
    }
    for (idx, p) in node.inner().iter().filter(|k| k.kind == "ParmVarDecl").enumerate() {
        let pname = if p.name().is_empty() { format!("p{idx}") } else { ident(p.name()) };
        let (pty, is_ref, _) = types::map_cpp_param(p.plain_type(), ctx);
        if is_ref {
            ctx.ref_locals.insert(pname.clone());
        }
        params.push(format!("{pname}: {pty}"));
    }

    let mut bctx = Ctx::new();
    bctx.indent = ctx.indent + 2;
    bctx.ref_locals = ctx.ref_locals.clone();
    bctx.current_class = Some(class_name.to_owned());
    bctx.current_method_const = is_const;
    bctx.in_throwing_fn = throwing;
    bctx.bases = ctx.bases.clone();
    bctx.virtuals = ctx.virtuals.clone();
    bctx.template_names = ctx.template_names.clone();

    let res = stmt::draft_compound(body, &mut bctx);
    ctx.leave_fn_scope(saved);

    match res {
        Ok(()) => {
            let pad = "    ".repeat(ctx.indent + 1);
            let mut out = Vec::new();
            let sig = if is_void && !throwing {
                format!("{pad}pub fn {fn_name}({}) {{", params.join(", "))
            } else {
                format!("{pad}pub fn {fn_name}({}) -> {ret_ty} {{", params.join(", "))
            };
            out.push(sig);
            out.extend(bctx.out);
            if throwing && is_void {
                out.push(format!("{pad}    Ok(())"));
            }
            out.push(format!("{pad}}}"));
            Some(out)
        }
        Err(reason) => {
            ctx.deferred.push((format!("{class_name}::{raw_name}"), reason));
            None
        }
    }
}

pub fn draft_member_call<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let kids = node.inner();
    let callee = kids.first().ok_or("empty CXXMemberCallExpr")?;
    let mut args = Vec::new();
    for a in &kids[1..] {
        args.push(expr::draft_expr(a, ctx)?);
    }
    if callee.kind == "MemberExpr" {
        let base = callee.inner().first().ok_or("empty MemberExpr callee")?;
        let base_rs = expr::draft_expr(base, ctx)?;
        let mname = callee.name();
        if mname.starts_with("operator ") && base.plain_type().contains("(lambda at ") {
            return Ok(base_rs);
        }
        let method = if mname.starts_with("operator") {
            operator_method_name(mname)
        } else {
            ident(mname)
        };
        if callee.arrow && base_rs != "self" {
            Ok(format!("(*{base_rs}).{method}({})", args.join(", ")))
        } else {
            Ok(format!("{base_rs}.{method}({})", args.join(", ")))
        }
    } else {
        Ok(format!("{}({})", expr::draft_expr(callee, ctx)?, args.join(", ")))
    }
}

pub fn draft_operator_call<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let kids = node.inner();
    if kids.is_empty() {
        return Err("empty CXXOperatorCallExpr".into());
    }
    let mut callee = kids[0];
    while matches!(callee.kind, "ImplicitCastExpr" | "ParenExpr") {
        callee = *callee.inner().first().ok_or("missing operator callee")?;
    }
    let op_str = callee
        .refers()
        .map(|r| r.name())
        .or(callee.name)
        .unwrap_or("operator()");
    let mut args = Vec::new();
    for a in &kids[1..] {
        args.push(expr::draft_expr(a, ctx)?);
    }
    // Common built-in-like ops for standard types (e.g. `fn(5)` on lambdas or `a + b`).
    if op_str == "operator()" && !args.is_empty() {
        let target = if args[0].starts_with("move |") { format!("({})", args[0]) } else { args[0].clone() };
        return Ok(format!("{target}({})", args[1..].join(", ")));
    }
    if args.len() == 2 {
        match op_str {
            "operator=" => return Ok(format!("{} = {}", args[0], args[1])),
            "operator+" => return Ok(format!("({}).op_add({})", args[0], args[1])),
            "operator-" => return Ok(format!("({}).op_sub({})", args[0], args[1])),
            "operator*" => return Ok(format!("({}).op_mul({})", args[0], args[1])),
            "operator==" => return Ok(format!("({}) == ({})", args[0], args[1])),
            "operator!=" => return Ok(format!("({}) != ({})", args[0], args[1])),
            "operator[]" => return Ok(format!("({})[({}) as usize]", args[0], args[1])),
            _ => {}
        }
    }
    let method = operator_method_name(op_str);
    if args.is_empty() {
        Ok(format!("{method}()"))
    } else {
        Ok(format!("{}.{method}({})", args[0], args[1..].join(", ")))
    }
}

pub fn draft_construct<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let ty = types::map_cpp_type(node.plain_type(), ctx);
    let deque = ty.starts_with("std::collections::VecDeque<");
    if ty.starts_with("Vec<") || deque {
        // Only elide the standard allocator. Other defaults can affect behavior.
        let args = match node.inner() {
            [args @ .., last] if last.kind == "CXXDefaultArgExpr"
                && last.plain_type().contains("std::allocator<") => args,
            args => args,
        };
        match args {
            [] => return Ok(format!("<{ty}>::new()")),
            [source] if types::map_cpp_type(source.plain_type(), ctx) == ty => {
                let value = expr::draft_expr(source, ctx)?;
                return Ok(if source.category == "lvalue" { format!("({value}).clone()") } else { value });
            }
            [list] if list.kind == "CXXStdInitializerListExpr" => {
                return Ok(format!("<{ty}>::from({})", expr::draft_expr(list, ctx)?));
            }
            [count] if matches!(types::map_cpp_type(count.plain_type(), ctx).as_str(),
                "u32" | "u64" | "usize" | "i32" | "i64") => {
                let n = expr::draft_expr(count, ctx)?;
                return Ok(format!("vec![Default::default(); ({n}) as usize]{}", if deque { ".into()" } else { "" }));
            }
            [first, last] => {
                if let (Some(a), Some(b)) = (range_receiver(first, "begin"), range_receiver(last, "end"))
                    && a.refers().is_some_and(|r| !r.id.is_empty() && b.refers().is_some_and(|s| s.id == r.id))
                {
                    return Ok(format!("{}.to_vec(){}", expr::draft_expr(a, ctx)?, if deque { ".into()" } else { "" }));
                }
            }
            _ => {}
        }
    }
    let mut args = Vec::new();
    for k in node.inner() {
        args.push(expr::draft_expr(k, ctx)?);
    }
    if let [arg] = args.as_slice() {
        if ty == "&'static str" || ty.starts_with('[') || ty.starts_with("Option<Box<") {
            return Ok(arg.clone());
        }
        if ty == "String" {
            return Ok(format!("String::from({arg})"));
        }
    }
    if args.is_empty() {
        Ok(types::default_value_for(&ty))
    } else if ty.contains('<') || ty.starts_with('[') {
        Ok(format!("<{ty}>::new({})", args.join(", ")))
    } else {
        Ok(format!("{ty}::new({})", args.join(", ")))
    }
}

fn range_receiver<'a>(call: N<'a>, method: &str) -> Option<N<'a>> {
    let [member] = call.inner() else { return None };
    if call.kind != "CXXMemberCallExpr" || member.kind != "MemberExpr" || member.name() != method || member.arrow {
        return None;
    }
    let mut base = *member.inner().first()?;
    while base.kind == "ImplicitCastExpr" {
        base = *base.inner().first()?;
    }
    (base.kind == "DeclRefExpr").then_some(base)
}

pub fn draft_new<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let inner = node.inner().first().ok_or("empty CXXNewExpr")?;
    let val = expr::draft_expr(inner, ctx)?;
    Ok(format!("Box::into_raw(Box::new({val}))"))
}

pub fn draft_delete<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let inner = node.inner().first().ok_or("empty CXXDeleteExpr")?;
    let ptr = expr::draft_expr(inner, ctx)?;
    Ok(format!("unsafe {{ if !({ptr}).is_null() {{ drop(Box::from_raw({ptr})); }} }}"))
}
