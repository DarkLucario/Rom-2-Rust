//! Phase 4: tables of virtual methods, `dynamic_cast`, and `throw`/`try`/`catch`.
//!
//! As in C++, an object starts with a pointer to the table of its real class. A class that is the first with
//! virtual methods has that pointer (`vptr`), the ones made of it use the pointer of their first such part.
//! The table of a class starts with the table of that part, so that one pointer serves both.
use super::{Ctx, expr, known, stmt, types};
use crate::ast::N;

/// A virtual method in the class that has it first.
struct Slot<'a> {
    name: String,
    /// What it takes after the object.
    params: Vec<String>,
    ret: String,
    method: N<'a>,
}

fn path<'a>(class: N<'a>, ctx: &Ctx<'a>) -> String {
    ctx.known.places.class(class.id).map_or_else(|| crate::types::ident(class.name()), |c| c.path.clone())
}

fn methods<'a>(class: N<'a>) -> impl Iterator<Item = N<'a>> {
    class.inner().iter().copied().filter(|k| matches!(k.kind, "CXXMethodDecl" | "CXXConversionDecl") && !k.is_static && k.storage != "static")
}

/// The project's own classes that this one is made of, each with the field for it.
pub fn bases<'a>(class: N<'a>, ctx: &Ctx<'a>) -> Vec<(String, N<'a>)> {
    class.bases().iter().filter_map(|b| {
        let ty = b.plain_type();
        let of = ctx.known.base(class, ty)?;
        let foreign = ctx.known.places.project && ctx.known.places.class(of.id).is_none();
        (!foreign && of.complete).then(|| (known::base_field(ty, ctx), of))
    }).collect()
}

fn parameters<'a>(m: N<'a>, ctx: &Ctx<'a>) -> Vec<String> {
    m.inner().iter().filter(|p| p.kind == "ParmVarDecl").map(|p| types::map_held(p.plain_type(), ctx)).collect()
}

fn result<'a>(m: N<'a>, ctx: &Ctx<'a>) -> String {
    let said = crate::compare_cpp::split_fn_signature(m.plain_type()).map_or("void", |(r, _)| r);
    types::map_held(&super::given_back(said, m), ctx)
}

/// The method of this very class that stands for `m` of another one.
fn same<'a>(class: N<'a>, m: N<'a>, ctx: &Ctx<'a>) -> Option<N<'a>> {
    methods(class).find(|k| k.name() == m.name() && types::keeps(k) == types::keeps(m) && parameters(k, ctx) == parameters(m, ctx))
}

/// The class that has this virtual method first, and the method there. None when it is not virtual.
fn first<'a>(class: N<'a>, m: N<'a>, ctx: &Ctx<'a>) -> Option<(N<'a>, N<'a>)> {
    fn below<'a>(class: N<'a>, m: N<'a>, ctx: &Ctx<'a>) -> Option<(N<'a>, N<'a>)> {
        bases(class, ctx).into_iter().find_map(|(_, b)| match same(b, m, ctx) {
            Some(k) => first(b, k, ctx),
            None => below(b, m, ctx),
        })
    }
    below(class, m, ctx).or_else(|| (m.is_virtual || m.is_pure).then_some((class, m)))
}

fn slots<'a>(class: N<'a>, ctx: &Ctx<'a>) -> Vec<Slot<'a>> {
    methods(class).filter(|m| first(class, m, ctx).is_some_and(|(c, _)| c.id == class.id)).map(|m| Slot {
        name: super::class::method_name(m.id, m.name(), ctx), params: parameters(m, ctx), ret: result(m, ctx), method: m,
    }).collect()
}

/// True for a class with a table: it has a virtual method or destructor, or is made of a class with one.
pub fn dynamic<'a>(class: N<'a>, ctx: &Ctx<'a>) -> bool {
    class.inner().iter().any(|k| matches!(k.kind, "CXXMethodDecl" | "CXXConversionDecl" | "CXXDestructorDecl") && (k.is_virtual || k.is_pure))
        || bases(class, ctx).iter().any(|(_, b)| dynamic(b, ctx))
}

/// The first part that has a table, which the class shares.
fn main_part<'a>(class: N<'a>, ctx: &Ctx<'a>) -> Option<(String, N<'a>)> {
    bases(class, ctx).into_iter().find(|(_, b)| dynamic(b, ctx))
}

/// True when the class itself is the first with a table, so that the pointer to it stands at its start.
pub fn makes_table<'a>(class: N<'a>, ctx: &Ctx<'a>) -> bool {
    dynamic(class, ctx) && main_part(class, ctx).is_none()
}

/// The fields that lead to the pointer to the table, with the class that has it.
fn root<'a>(class: N<'a>, ctx: &Ctx<'a>) -> (Vec<String>, N<'a>) {
    let (mut fields, mut at) = (Vec::new(), class);
    while let Some((field, below)) = main_part(at, ctx) {
        fields.push(field);
        at = below;
    }
    (fields, at)
}

fn dotted(fields: &[String]) -> String {
    fields.iter().map(|f| format!(".{f}")).collect()
}

/// `at` as a pointer to the object that has it as the part behind `fields`.
fn outer(at: &str, class: &str, fields: &[String]) -> String {
    if fields.is_empty() { format!("{at} as *mut {class}") } else { format!("{at}.wrapping_byte_sub(std::mem::offset_of!({class}, {})) as *mut {class}", fields.join(".")) }
}

fn arrow(ret: &str) -> String {
    if ret == "()" { String::new() } else { format!(" -> {ret}") }
}

fn given(params: &[String]) -> (String, String) {
    (params.iter().enumerate().map(|(i, p)| format!(", __a{i}: {p}")).collect(), (0..params.len()).map(|i| format!("__a{i}")).collect::<Vec<_>>().join(", "))
}

/// The type of the table, how its methods are called, and what an object of the class has in it.
pub fn write_tables<'a>(class: N<'a>, name: &str, ctx: &mut Ctx<'a>) {
    let own = slots(class, ctx);
    let main = main_part(class, ctx);
    ctx.push("#[repr(C)]");
    ctx.push(format!("pub struct {name}VTable {{"));
    match &main {
        Some((_, b)) => { let b = path(b, ctx); ctx.push(format!("    pub base: {b}VTable,")) }
        None => {
            ctx.push(format!("    pub delete: unsafe fn(*mut {name}),"));
            ctx.push(format!("    pub part: unsafe fn(*mut {name}, std::any::TypeId) -> *mut (),"));
        }
    }
    for s in &own {
        ctx.push(format!("    pub {}: unsafe fn(*mut {name}{}){},", s.name, s.params.iter().map(|p| format!(", {p}")).collect::<String>(), arrow(&s.ret)));
    }
    ctx.push("}");
    ctx.push("");

    let (to_root, root_class) = root(class, ctx);
    let (way, root_name) = (dotted(&to_root), path(root_class, ctx));
    ctx.push(format!("impl {name} {{"));
    for s in &own {
        let (takes, gives) = given(&s.params);
        ctx.push(format!("    pub fn virtual_{}(this: *mut Self{takes}){} {{ unsafe {{ ((*((*this){way}.vptr as *const {name}VTable)).{})(this{}{gives}) }} }}",
            s.name.trim_start_matches("r#"), arrow(&s.ret), s.name, if s.params.is_empty() { "" } else { ", " }));
    }
    ctx.push(format!("    pub unsafe fn cpp_delete(this: *mut Self) {{ unsafe {{ if !this.is_null() {{ let at = &raw mut (*this){way}; ((*((*at).vptr as *const {root_name}VTable)).delete)(at) }} }} }}"));
    ctx.push("    /// `dynamic_cast`");
    ctx.push(format!("    pub unsafe fn cpp_part<T: 'static>(this: *mut Self) -> *mut T {{ unsafe {{ if this.is_null() {{ return std::ptr::null_mut(); }} let at = &raw mut (*this){way}; ((*((*at).vptr as *const {root_name}VTable)).part)(at, std::any::TypeId::of::<T>()) as *mut T }} }}"));
    ctx.push("    /// Says to every part of the object that this is its real class.");
    ctx.push("    pub fn cpp_tables(&mut self) {");
    for (fields, chain) in all_roots(class, ctx) {
        // The table goes as far up as each class shares the one of its part.
        let mut top = chain.len() - 1;
        while top > 0 && main_part(chain[top - 1], ctx).is_some_and(|(f, _)| f == fields[top - 1]) {
            top -= 1;
        }
        let table = table(top, name, &fields, &chain, ctx);
        let (ty, at) = (if top == 0 { name.to_owned() } else { path(chain[top], ctx) }, path(chain[chain.len() - 1], ctx));
        ctx.push(format!("        self{}.vptr = {{ const TABLE: {ty}VTable = {table}; &TABLE as *const {ty}VTable as *const {at}VTable }};", dotted(&fields)));
    }
    ctx.push("    }");
    ctx.push("}");
    ctx.push("");
}

/// The ways from the class to each pointer to a table, with the classes on them.
fn all_roots<'a>(class: N<'a>, ctx: &Ctx<'a>) -> Vec<(Vec<String>, Vec<N<'a>>)> {
    if makes_table(class, ctx) {
        return vec![(Vec::new(), vec![class])];
    }
    bases(class, ctx).into_iter().flat_map(|(field, b)| all_roots(b, ctx).into_iter().map(move |(mut fields, mut chain)| {
        fields.insert(0, field.clone());
        chain.insert(0, class);
        (fields, chain)
    })).collect()
}

/// All parts of an object, for `dynamic_cast`.
fn all_parts<'a>(class: N<'a>, ctx: &Ctx<'a>) -> Vec<(Vec<String>, N<'a>)> {
    bases(class, ctx).into_iter().flat_map(|(field, b)| {
        std::iter::once((Vec::new(), b)).chain(all_parts(b, ctx)).map(move |(mut fields, c)| {
            fields.insert(0, field.clone());
            (fields, c)
        }).collect::<Vec<_>>()
    }).collect()
}

/// Finds the part of the object `at` whose class is `id`.
pub fn tests<'a>(class: N<'a>, ctx: &Ctx<'a>) -> String {
    let parts = all_parts(class, ctx);
    // What stands twice in the object has no single place.
    let once = parts.iter().filter(|(_, c)| parts.iter().filter(|(_, d)| d.id == c.id).count() == 1);
    once.map(|(way, c)| format!("if id == std::any::TypeId::of::<{}>() {{ return &raw mut (*at){} as *mut () }} ", path(c, ctx), dotted(way))).collect()
}

/// The table for the part at `chain[at]` of an object of the class `name`.
fn table<'a>(at: usize, name: &str, fields: &[String], chain: &[N<'a>], ctx: &Ctx<'a>) -> String {
    let class_name = |i: usize| if i == 0 { name.to_owned() } else { path(chain[i], ctx) };
    let here = class_name(at);
    let mut out = format!("{here}VTable {{ ");
    if at + 1 < chain.len() {
        out += &format!("base: {}, ", table(at + 1, name, fields, chain, ctx));
    } else {
        let whole = outer("at", name, &fields[..at]);
        out += &format!("delete: {{ unsafe fn call(at: *mut {here}) {{ unsafe {{ drop(Box::from_raw({whole})) }} }} call }}, ");
        let mut tests = tests(chain[0], ctx);
        if ctx.known.places.project {
            let own = |n: &str| ctx.own(n);
            tests += &format!("if id == std::any::TypeId::of::<{}>() {{ return at as *mut () }} if id == std::any::TypeId::of::<{}>() {{ fn who() -> std::any::TypeId {{ std::any::TypeId::of::<{name}>() }} return who as fn() -> std::any::TypeId as *mut () }} ", own("CppWhole"), own("CppWho"));
        }
        out += &format!("part: {{ unsafe fn call(at: *mut {here}, id: std::any::TypeId) -> *mut () {{ unsafe {{ let at = {whole}; if id == std::any::TypeId::of::<{name}>() {{ return at as *mut () }} {tests}std::ptr::null_mut() }} }} call }}, ");
    }
    for s in slots(chain[at], ctx) {
        let (takes, gives) = given(&s.params);
        let real = (0..=at).find_map(|i| same(chain[i], s.method, ctx).map(|m| (i, m)));
        let does = match real {
            Some((i, m)) if !m.is_pure => {
                let class = class_name(i);
                let call = format!("(*({})).{}({gives})", outer("at", &class, &fields[i..at]), super::class::method_name(m.id, m.name(), ctx));
                let ret = result(m, ctx);
                // It may say more exactly what it gives: a part of that is what the first one promised.
                if ret != s.ret && ret.starts_with('*') && s.ret.starts_with('*') { format!("({})({call})", covariant(m, s.method, ctx)) } else { call }
            }
            _ => "panic!(\"pure virtual method called\")".into(),
        };
        out += &format!("{}: {{ unsafe fn call(at: *mut {here}{takes}){} {{ unsafe {{ {does} }} }} call }}, ", s.name, arrow(&s.ret));
    }
    out + "}"
}

/// From the result of a method to the one of the method that it stands for.
fn covariant<'a>(m: N<'a>, of: N<'a>, ctx: &Ctx<'a>) -> String {
    let said = |m: N<'a>| crate::compare_cpp::split_fn_signature(m.plain_type()).map_or("void", |(r, _)| r).to_owned();
    super::class::step(&types::strip_cv(said(m).trim_end_matches(['*', '&', ' '])), &types::strip_cv(said(of).trim_end_matches(['*', '&', ' '])), ctx)
        .unwrap_or_else(|_| "|__p| __p".into())
}

/// `object.method(args)` for a virtual method, which the real class of the object decides. None when C++ knows it already.
pub fn call<'a>(callee: N<'a>, base: N<'a>, base_rs: &str, args: &[String], ctx: &Ctx<'a>) -> Option<String> {
    let m = ctx.known.places.methods.get(ctx.known.first(callee.decl_id))?;
    let class = ctx.known.places.class(m.class)?.node;
    if expr::is_made(base) && !callee.arrow || named(callee, base, class, m.node, ctx) {
        return None;
    }
    asked(callee.decl_id, base_rs, args, ctx)
}

/// The method with this declaration, or the one that stands for it in the real class of the object. None when it is not virtual.
pub fn asked<'a>(id: &str, base_rs: &str, args: &[String], ctx: &Ctx<'a>) -> Option<String> {
    let known = ctx.known.clone();
    let m = known.places.methods.get(known.first(id))?;
    let class = known.places.class(m.class)?.node;
    let (has, slot) = first(class, m.node, ctx)?;
    let at = format!("(&raw const {}).cast_mut()", if base_rs == "self" { "*self" } else { base_rs });
    let at = if has.id == class.id { at } else {
        let (fields, _) = known::base_path_of(class, has, ctx)?;
        if fields.is_empty() { at } else { format!("&raw mut (*{at}){}", dotted(&fields)) }
    };
    let name = super::class::method_name(slot.id, slot.name(), ctx);
    let given: String = args.iter().map(|a| format!(", {a}")).collect();
    let call = format!("{}::virtual_{}({}{given})", path(has, ctx), name.trim_start_matches("r#"), if at.starts_with('&') { format!("unsafe {{ {at} }}") } else { at });
    Some(call)
}

/// What `&Class::method` is for a virtual method: the object still decides which one runs.
pub fn pointed<'a>(method: N<'a>, ctx: &Ctx<'a>) -> Option<String> {
    let m = ctx.known.places.methods.get(ctx.known.first(method.id))?;
    let class = ctx.known.places.class(m.class)?;
    let (has, slot) = first(class.node, m.node, ctx)?;
    let (fields, _) = known::base_path_of(class.node, has, ctx)?;
    let names: Vec<String> = (0..m.node.inner().iter().filter(|p| p.kind == "ParmVarDecl").count()).map(|i| format!("__a{i}")).collect();
    let keeps = types::keeps(m.node);
    Some(format!("|__o: &{}{}{}| {}::virtual_{}((&raw {} (*__o){}){}{})", if keeps { "" } else { "mut " }, class.path, names.iter().map(|n| format!(", {n}")).collect::<String>(),
        path(has, ctx), super::class::method_name(slot.id, slot.name(), ctx).trim_start_matches("r#"), if keeps { "const" } else { "mut" }, dotted(&fields), if keeps { ".cast_mut()" } else { "" },
        names.iter().map(|n| format!(", {n}")).collect::<String>()))
}

/// True for `Base::method()`, which means the one of that class.
fn named<'a>(callee: N<'a>, base: N<'a>, class: N<'a>, m: N<'a>, ctx: &Ctx<'a>) -> bool {
    let mut object = base;
    while matches!(object.kind, "ImplicitCastExpr" | "ParenExpr") && let [inner] = object.inner() {
        object = *inner;
    }
    // Without `this->` the text starts with the name itself, or with the class before it.
    if object.kind == "CXXThisExpr" && object.begin.offset == callee.begin.offset && object.end.length != "this".len() {
        return callee.begin.offset != callee.end.offset;
    }
    // A class between would have been asked first.
    let Some(from) = ctx.known.records(&types::strip_cv(object.plain_type().trim_end_matches(['*', '&', ' ']))).first().copied() else { return false };
    fn hidden<'a>(at: N<'a>, to: N<'a>, m: N<'a>, ctx: &Ctx<'a>) -> bool {
        at.id != to.id && (methods(at).any(|k| k.name() == m.name()) || bases(at, ctx).into_iter().filter(|(_, b)| known::base_path_of(b, to, ctx).is_some()).any(|(_, b)| hidden(b, to, m, ctx)))
    }
    hidden(from, class, m, ctx)
}

/// The class behind a pointer or a reference, when it has a table.
pub fn real<'a>(ty: &str, ctx: &Ctx<'a>) -> Option<String> {
    let class = *ctx.known.records(&types::strip_cv(ty.trim_end_matches(['*', '&', ' ']))).first()?;
    let foreign = ctx.known.places.project && types::map_cpp_type(ty.trim_end_matches(['*', '&', ' ']), ctx).starts_with(super::library::MODULE);
    (!foreign && dynamic(class, ctx)).then(|| path(class, ctx))
}

/// `dynamic_cast<T*>(p)` and `dynamic_cast<T&>(p)`.
pub fn draft_dynamic<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let of = *node.inner().first().ok_or("empty dynamic_cast")?;
    let class = real(of.plain_type(), ctx).ok_or("dynamic_cast from a class without a table")?;
    let value = expr::draft_expr(of, ctx)?;
    let to = types::map_cpp_type(&types::strip_cv(node.plain_type().trim_end_matches(['*', '&', ' '])), ctx);
    if node.plain_type().trim_end().ends_with('*') {
        return Ok(format!("unsafe {{ {class}::cpp_part::<{to}>(({value}).cast_mut()) }}").replace(".cast_mut()", if types::map_cpp_type(of.plain_type(), ctx).starts_with("*const") { ".cast_mut()" } else { "" }));
    }
    let bad = format!("{}::text(&[\"std::bad_cast\", \"std::exception\"], \"std::bad_cast\")", ctx.own("CppThrown"));
    Ok(format!("(*{{ let __p = unsafe {{ {class}::cpp_part::<{to}>((&raw const {value}).cast_mut()) }}; if __p.is_null() {{ {bad} }} __p }})"))
}

/// The names under which a handler can catch a value of this type.
fn kinds<'a>(ty: &str, ctx: &Ctx<'a>) -> Vec<String> {
    let mut all = vec![types::strip_cv(ty.trim_end_matches(['&', ' ']))];
    let mut i = 0;
    while i < all.len() {
        let mut more: Vec<String> = ctx.known.records(&all[i]).first().map_or_else(Vec::new, |r| r.bases().iter().map(|b| types::strip_cv(b.plain_type())).collect());
        if more.is_empty() {
            more.extend(match all[i].as_str() {
                "std::invalid_argument" | "std::out_of_range" | "std::domain_error" | "std::length_error" => Some("std::logic_error"),
                "std::range_error" | "std::overflow_error" | "std::underflow_error" | "std::system_error" => Some("std::runtime_error"),
                "std::runtime_error" | "std::logic_error" | "std::bad_alloc" | "std::bad_cast" => Some("std::exception"),
                _ => None,
            }.map(str::to_owned));
        }
        all.extend(more.into_iter().filter(|m| !m.is_empty()));
        i += 1;
    }
    all
}

pub fn draft_throw<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let Some(value) = node.inner().first().copied() else { return Ok("std::panic::resume_unwind(__cpp_err)".into()) };
    let ty = value.plain_type();
    let names = kinds(ty, ctx).iter().map(|k| format!("{k:?}")).collect::<Vec<_>>().join(", ");
    let mapped = types::map_cpp_type(ty, ctx);
    // An error of a library is its name and its text.
    if types::strip_cv(ty).starts_with("std::") && !matches!(mapped.as_str(), "String" | "&'static str") || mapped.starts_with(super::library::MODULE) {
        let made = crate::ast::walk(value).filter(|k| matches!(k.kind, "CXXConstructExpr" | "CXXTemporaryObjectExpr") && types::strip_cv(k.plain_type()) == types::strip_cv(ty)).last();
        let said = made.and_then(|m| m.inner().first().copied()).filter(|s| s.kind != "CXXDefaultArgExpr");
        let text = match said { Some(s) => { let v = expr::draft_expr(s, ctx)?; super::class::text(s, &v, ctx) } None => None };
        return Ok(format!("{}::text(&[{names}], &{})", ctx.own("CppThrown"), text.unwrap_or_else(|| format!("{:?}", types::strip_cv(ty)))));
    }
    let value = expr::draft_expr(value, ctx)?;
    Ok(format!("{}::object::<{mapped}>(&[{names}], {value})", ctx.own("CppThrown")))
}

/// `try` runs in a closure, which gives `Some` of what the function has to return.
pub fn draft_try<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<(), String> {
    let kids = node.inner();
    let try_body = kids.first().copied().ok_or("empty CXXTryStmt")?;
    let mut tctx = ctx.child();
    tctx.indent = ctx.indent + 1;
    tctx.mut_locals = ctx.mut_locals.clone();
    tctx.in_try = true;
    tctx.gives = ctx.gives.clone();
    tctx.current_class = ctx.current_class.clone();
    tctx.current_method_const = ctx.current_method_const;
    tctx.bases = ctx.bases.clone();
    tctx.template_names = ctx.template_names.clone();
    stmt::draft_stmt(try_body, &mut tctx)?;
    ctx.deferred.append(&mut tctx.deferred);

    fn returns(n: N<'_>) -> bool {
        n.kind == "ReturnStmt" || n.inner().iter().any(|k| k.kind != "LambdaExpr" && k.kind != "CXXRecordDecl" && returns(k))
    }
    let leaves = returns(try_body);
    ctx.push("match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {");
    ctx.out.extend(tctx.out);
    ctx.push(if leaves { "    #[allow(unreachable_code)] None" } else { "    None::<()>" });
    ctx.push("})) {");
    ctx.indent += 1;
    let made = format!("Ok(Some(())) => return unsafe {{ {}(this) }},", ctx.own("cpp_made"));
    ctx.push(match (leaves, ctx.in_try, ctx.making) {
        (false, ..) => "Ok(_) => {}",
        (_, true, _) => "Ok(Some(__v)) => return Some(__v),",
        (_, _, true) if ctx.me != "this" => &made,
        (_, _, true) => "Ok(Some(())) => return this,",
        _ => "Ok(Some(__v)) => return __v,",
    });
    if leaves {
        ctx.push(if stmt::leaves(try_body) { "Ok(None) => unreachable!()," } else { "Ok(None) => {}" });
    }
    let thrown = ctx.own("CppThrown");
    for catch in kids.iter().skip(1).filter(|k| k.kind == "CXXCatchStmt") {
        let body = catch.inner().last().copied().ok_or("empty CXXCatchStmt")?;
        let var = catch.inner().iter().find(|k| k.kind == "VarDecl").copied();
        let Some(var) = var else {
            ctx.push(format!("Err(__cpp_err) if {thrown}::is(&__cpp_err, \"...\") => {{"));
            ctx.indent += 1;
            stmt::draft_stmt(body, ctx)?;
            ctx.indent -= 1;
            ctx.push("}");
            continue;
        };
        let ty = types::strip_cv(var.plain_type().trim_end_matches(['&', ' ']));
        // `const char *`: what it points to stays as it is.
        let mapped = types::map_cpp_type(if ty.ends_with('*') { var.plain_type() } else { &ty }, ctx);
        ctx.push(format!("Err(__cpp_err) if {thrown}::is(&__cpp_err, {ty:?}) => {{"));
        ctx.indent += 1;
        if !var.name().is_empty() {
            let name = crate::types::ident(var.name());
            if ty.starts_with("std::") && mapped != "String" || mapped.starts_with(super::library::MODULE) {
                ctx.caught.insert(var.id);
                ctx.push(format!("let {name} = {thrown}::what_of(&__cpp_err);"));
            } else if types::held(var.plain_type()).is_some() {
                ctx.push(format!("let {name}: *mut {mapped} = {thrown}::get::<{mapped}>(&__cpp_err);"));
            } else {
                ctx.push(format!("let mut {name}: {mapped} = unsafe {{ (*{thrown}::get::<{mapped}>(&__cpp_err)).clone() }};"));
            }
        }
        stmt::draft_stmt(body, ctx)?;
        ctx.indent -= 1;
        ctx.push("}");
    }
    ctx.push("Err(__cpp_err) => std::panic::resume_unwind(__cpp_err),");
    ctx.indent -= 1;
    ctx.push("}");
    Ok(())
}
