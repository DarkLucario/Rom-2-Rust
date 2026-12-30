//! Phase 3: C++ classes, fields, methods, constructors, destructors (`Drop`), operators, and `new`/`delete`.
use super::{Ctx, dispatch, expr, fn_has_throw, known, stmt, types};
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
        if node.name().is_empty() {
            ctx.deferred.push((name, "unnamed member of several versions of a template".into()));
        }
        return;
    }
    // What it has in it without a name gets one, and is written first.
    for k in node.inner().iter().filter(|k| k.kind == "CXXRecordDecl" && k.complete && k.name().is_empty()) {
        draft_class_as(k, &known::unnamed_record(k), ctx);
    }
    let union = node.tag == "union";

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
    let mut own = std::collections::HashMap::new();
    for (fname, k) in known::fields_of(node) {
        let fty = types::map_cpp_type(k.plain_type(), ctx);
        let fty = if union && !known::is_plain(&fty) { format!("std::mem::ManuallyDrop<{fty}>") } else { fty };
        if let Some(value) = known::own_value(k) {
            own.insert(fname.clone(), value);
        }
        fields.push((fname, fty));
    }

    ctx.push("#[repr(C)]");
    if union {
        // Written by hand below.
    } else if !own.is_empty() {
        ctx.push("#[derive(Debug, Clone)]");
    } else if !has_own_vtable && !base_has_vtable {
        ctx.push("#[derive(Debug, Clone, Default)]");
    } else {
        ctx.push("#[derive(Debug, Clone)]");
    }
    if fields.is_empty() {
        ctx.push(format!("pub struct {name};"));
    } else {
        ctx.push(format!("pub {} {name} {{", if union { "union" } else { "struct" }));
        ctx.indent += 1;
        for (fname, fty) in &fields {
            ctx.push(format!("pub {fname}: {fty},"));
        }
        ctx.indent -= 1;
        ctx.push("}");
    }
    ctx.push("");

    if union && !fields.is_empty() {
        ctx.push(format!("impl Clone for {name} {{ fn clone(&self) -> Self {{ unsafe {{ std::ptr::read(self) }} }} }}"));
        ctx.push(format!("impl std::fmt::Debug for {name} {{ fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {{ f.write_str(\"{name}\") }} }}"));
    }
    if (union && !fields.is_empty()) || !own.is_empty() {
        draft_default(&name, &fields, &own, union, ctx);
    }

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
                if let Some(lines) = draft_ctor(k, &name, &fields, &own, union, ctor_index, has_own_vtable, ctx) {
                    method_lines.extend(lines);
                }
                ctor_index += 1;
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

/// What an object holds when nothing else is said: the values that the class gives, and zeros.
fn draft_default<'a>(name: &str, fields: &[(String, String)], own: &std::collections::HashMap<String, N<'a>>, union: bool, ctx: &mut Ctx<'a>) {
    let mut set = Vec::new();
    for (fname, fty) in fields {
        let Some(value) = own.get(fname) else { continue };
        match expr::draft_expr(value, ctx) {
            Ok(v) => set.push((fname.clone(), wrap(fty, v.replace("self.", "this.")))),
            Err(reason) => {
                ctx.deferred.push((format!("{name}::{fname}"), reason));
                return;
            }
        }
    }
    ctx.push(format!("impl Default for {name} {{"));
    ctx.push("    fn default() -> Self {");
    if union {
        ctx.push("        let mut this: Self = unsafe { std::mem::zeroed() };");
    } else {
        ctx.push("        let mut this = Self {");
        for (fname, fty) in fields {
            // One value may use another, so these are set below, in their order.
            ctx.push(format!("            {fname}: {},", if fname == "vptr" { "std::ptr::null()".into() } else { types::default_value_for(fty) }));
        }
        ctx.push("        };");
    }
    for (fname, value) in set {
        ctx.push(format!("        this.{fname} = {value};"));
    }
    ctx.push("        this");
    ctx.push("    }");
    ctx.push("}");
    ctx.push("");
}

fn wrap(ty: &str, value: String) -> String {
    if ty.starts_with("std::mem::ManuallyDrop<") { format!("std::mem::ManuallyDrop::new({value})") } else { value }
}

fn draft_ctor<'a>(
    node: N<'a>,
    class_name: &str,
    fields: &[(String, String)],
    own: &std::collections::HashMap<String, N<'a>>,
    union: bool,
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
        let base = ci.part("baseInit").first().map(|b| known::base_field(&types::map_cpp_type(b.plain_type(), ctx)));
        let unnamed = ci.part("anyInit").first().and_then(|f| ctx.known.fields.get(f.id)).map(|f| f.name.clone());
        let field_name = base.or(unnamed).unwrap_or_else(|| ident(field_name));
        // The class's own value is used below, as for a constructor that says nothing.
        let Some(val) = ci.inner().first().filter(|v| v.kind != "CXXDefaultInitExpr" && !field_name.is_empty()) else { continue };
        let known = fields.iter().any(|f| f.0 == field_name);
        match expr::draft_expr(val, ctx) {
            Ok(rs) if known => { inits.insert(field_name, rs); }
            result => {
                let reason = result.err().unwrap_or_else(|| "sets a member of an unnamed member".into());
                ctx.deferred.push((format!("{class_name}::{class_name}"), format!("{field_name}: {reason}")));
                ctx.leave_fn_scope(saved);
                return None;
            }
        }
    }
    for (fname, value) in own {
        if !inits.contains_key(fname) && !union {
            match expr::draft_expr(value, ctx) {
                Ok(rs) => { inits.insert(fname.clone(), rs); }
                Err(reason) => {
                    ctx.deferred.push((format!("{class_name}::{class_name}"), format!("{fname}: {reason}")));
                    ctx.leave_fn_scope(saved);
                    return None;
                }
            }
        }
    }

    let mut out = Vec::new();
    let pad = "    ".repeat(ctx.indent + 1);
    out.push(format!("{pad}pub fn {fn_name}({}) -> Self {{", params.join(", ")));
    if union {
        out.push(format!("{pad}    let mut this = Self::default();"));
        for (fname, fty) in fields {
            if let Some(value) = inits.get(fname) {
                out.push(format!("{pad}    this.{fname} = {};", wrap(fty, value.clone())));
            }
        }
    } else {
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
    }

    if let Some(body) = node.inner().iter().find(|k| k.kind == "CompoundStmt")
        && !body.inner().is_empty()
    {
        let mut bctx = ctx.child();
        bctx.indent = ctx.indent + 2;
        bctx.ref_locals = ctx.ref_locals.clone();
        bctx.current_class = Some(class_name.to_owned());
        if let Err(reason) = stmt::draft_compound(*body, &mut bctx) {
            ctx.deferred.push((format!("{class_name}::{class_name}"), reason));
            ctx.leave_fn_scope(saved);
            return None;
        }
        for line in known::guarded(*body, ctx.indent + 2, bctx.out, ctx) {
            out.push(line.replace("self.", "this."));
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
    let mut bctx = ctx.child();
    bctx.indent = ctx.indent + 2;
    bctx.current_class = Some(class_name.to_owned());
    match stmt::draft_compound(body, &mut bctx) {
        Ok(()) => {
            ctx.push(format!("impl Drop for {class_name} {{"));
            ctx.push("    fn drop(&mut self) {");
            let lines = known::guarded(body, ctx.indent + 2, bctx.out, ctx);
            ctx.out.extend(lines);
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

    let mut bctx = ctx.child();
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
            out.extend(known::guarded(*body, ctx.indent + 2, bctx.out, ctx));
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
    let args = expr::arguments(callee,&kids[1..],ctx)?;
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
    let target = callee.refers();
    let object = usize::from(target.is_some_and(|t| t.kind == "CXXMethodDecl"));
    let mut args = Vec::new();
    for (i, a) in kids[1..].iter().enumerate() {
        args.push(match target {
            Some(t) if a.kind == "CXXDefaultArgExpr" && a.inner().is_empty() && i >= object => known::default_argument(t.id, i - object, ctx)?,
            _ => expr::draft_expr(a, ctx)?,
        });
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
    let given = match node.inner() {
        [given @ .., last] if last.kind == "CXXDefaultArgExpr" && last.plain_type().contains("std::allocator<") => given,
        given => given,
    };
    let found = known::constructors(node, ctx);
    let args = known::construct_arguments(given, &found, ctx)?;
    let library = node.plain_type().contains("std::");
    if !library && let [(_, ctor), ..] = found.as_slice() && ctor.is_implicit && let [arg] = args.as_slice() {
        // Only copying and moving take something and are made by the compiler.
        return Ok(if ctor.qual.contains("&&") { arg.clone() } else { format!("({arg}).clone()") });
    }
    let mut places: Vec<_> = found.iter().filter(|(_, c)| !c.is_defaulted || !args.is_empty()).filter_map(|(at, _)| *at).collect();
    places.dedup();
    let new = match places.as_slice() {
        [at] if !library && *at > 0 => format!("new_{at}"),
        _ => "new".to_owned(),
    };
    if let [arg] = args.as_slice() {
        if ty == "&'static str" || ty.starts_with('[') || ty.starts_with("Option<Box<") {
            return Ok(arg.clone());
        }
        if ty == "String" {
            return Ok(format!("String::from({arg})"));
        }
    }
    if args.is_empty() && (library || places.is_empty()) {
        Ok(types::default_value_for(&ty))
    } else if ty.contains('<') || ty.starts_with('[') {
        Ok(format!("<{ty}>::{new}({})", args.join(", ")))
    } else {
        Ok(format!("{ty}::{new}({})", args.join(", ")))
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
