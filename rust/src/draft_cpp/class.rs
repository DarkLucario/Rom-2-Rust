//! Phase 3: C++ classes, fields, methods, constructors, destructors (`Drop`), operators, and `new`/`delete`.
use super::{Ctx, dispatch, expr, known, places, stmt, types};
use crate::ast::N;
use crate::types::ident;

/// A class under the name that its uses give it.
pub fn draft_placed<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let placed = ctx.known.places.class(node.id).and_then(|c| c.path.rsplit("::").next().map(str::to_owned));
    let name = placed.unwrap_or_else(|| if node.name().is_empty() { known::unnamed_record(node) } else { places::member(&ctx.prefix, node.name()) });
    draft_class_as(node, &name, ctx);
}

/// What a class has in it that Rust only allows next to it: types, constants and shared variables.
fn draft_inner<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    for k in node.inner().iter().filter(|k| !k.is_implicit) {
        match k.kind {
            "CXXRecordDecl" | "RecordDecl" if k.complete => draft_placed(k, ctx),
            "EnumDecl" => super::draft_enum(k, ctx),
            "TypedefDecl" | "TypeAliasDecl" => super::draft_type_alias(k, ctx),
            "VarDecl" if k.init || k.inline || k.constexpr => super::draft_global_var(k, ctx),
            "ClassTemplateDecl" if !apart(k, ctx) => super::templates::draft_class_template(k, ctx),
            _ => {}
        }
    }
}

/// True for a class of a header: every file that uses its member templates makes other versions of them,
/// so `gather.rs` puts those together.
fn apart<'a>(node: N<'a>, ctx: &Ctx<'a>) -> bool {
    ctx.known.places.project && !ctx.versions && !places::is_unit(node.loc.file)
}

/// The versions of member templates that this file makes, as an `impl` for the class, and the path of that.
pub fn draft_member_versions<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Option<String> {
    let known = ctx.known.clone();
    let class = known.places.class(node.id).filter(|c| std::ptr::eq(c.node.id, node.id) || c.node.id == node.id)?;
    let has = |m: &N<'a>| m.is_defaulted || m.inner().iter().any(|c| c.kind == "CompoundStmt");
    let lines = ctx.within(format!("{}::", class.full), String::new(), |ctx| {
        let mut lines = Vec::new();
        let (fields, own, vtable) = layout(node, ctx);
        for (new, k) in known::made(node).iter().filter(|(_, k)| (super::templates::is_version(k) || known::taken_over(k)) && has(k)) {
            lines.extend(draft_ctor(node, k, &class.path, &fields, &own, node.tag == "union", new, vtable, ctx).unwrap_or_default());
        }
        for t in node.inner().iter().filter(|k| k.kind == "FunctionTemplateDecl") {
            for m in t.inner().iter().filter(|v| matches!(v.kind, "CXXMethodDecl" | "CXXConversionDecl") && super::templates::is_version(v) && has(v)) {
                lines.extend(super::templates::with_packs(*t, m, ctx, |ctx| draft_method(m, &class.path, ctx)).unwrap_or_default());
            }
        }
        lines
    });
    if lines.is_empty() {
        return None;
    }
    ctx.push(format!("impl {} {{", class.path));
    ctx.out.extend(lines);
    ctx.push("}");
    Some(class.path.clone())
}

/// A method, constructor or destructor that stands outside its class.
pub fn draft_outside<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let known = ctx.known.clone();
    if known.places.patterns.contains(node.parent) {
        return; // Each version of the template has its own copy.
    }
    let Some(class) = known.places.class(node.parent) else {
        ctx.deferred.push((node.name().to_owned(), "its class is not known".into()));
        return;
    };
    let first = known.first(node.id);
    let before = ctx.deferred.len();
    let scope = format!("{}::", class.full);
    let lines = ctx.within(scope, String::new(), |ctx| match node.kind {
        "CXXDestructorDecl" => {
            let dynamic = dispatch::dynamic(class.node, ctx);
            draft_dtor(node, &class.path, dynamic, ctx);
            None
        }
        "CXXConstructorDecl" => {
            let new = known::made(class.node).into_iter().find(|(_, k)| k.id == first).map_or("new".to_owned(), |(new, _)| new);
            let (fields, own, vtable) = layout(class.node, ctx);
            draft_ctor(class.node, node, &class.path, &fields, &own, class.node.tag == "union", &new, vtable, ctx)
        }
        _ => draft_method(node, &class.path, ctx),
    });
    if let Some(lines) = lines {
        ctx.push(format!("impl {} {{", class.path));
        ctx.out.extend(lines);
        ctx.push("}");
        ctx.push("");
    }
    if ctx.deferred.len() == before {
        ctx.drafted.push(node.name().to_owned());
    }
}

type Fields<'a> = (Vec<(String, String)>, std::collections::HashMap<String, N<'a>>, bool);

/// True for a constructor that only takes another object of its class.
fn takes_its_own(ctor: N<'_>) -> bool {
    let params: Vec<_> = ctor.inner().iter().filter(|p| p.kind == "ParmVarDecl").collect();
    let class = ctor.name();
    let Some(first) = params.first().filter(|_| params[1..].iter().all(|p| p.init)) else { return false };
    let said = types::strip_cv(first.plain_type().trim_end_matches(['&', ' ']));
    let short = said.split('<').next().unwrap_or(&said).rsplit("::").next().unwrap_or(&said);
    first.plain_type().ends_with('&') && short.trim() == class.split('<').next().unwrap_or(class)
}

/// The constructor with which a class copies itself, where it does more than to copy its fields.
fn copier<'a>(class: N<'a>) -> Option<(String, N<'a>)> {
    known::made(class).into_iter().find(|(_, k)| k.kind == "CXXConstructorDecl" && !k.is_defaulted && takes_its_own(k) && !super::templates::is_version(k)
        && k.inner().iter().find(|p| p.kind == "ParmVarDecl").is_some_and(|p| !p.plain_type().ends_with("&&") && types::is_const_qualified(p.plain_type())))
}

/// A copy of a field. A shared number has none in Rust, so it is read.
fn again(place: &str, ty: &str) -> String {
    if super::keys::own_name(ty) == Some("CppAtomic") {
        format!("{place}.clone()")
    } else if ty.starts_with("std::sync::atomic::Atomic") {
        format!("{ty}::new({place}.load(std::sync::atomic::Ordering::SeqCst))")
    } else if ty.contains("std::sync::atomic::Atomic") && let Some((of, _)) = ty.strip_prefix('[').and_then(|t| t.rsplit_once(';')) {
        format!("std::array::from_fn(|__i| {})", again(&format!("{place}[__i]"), of))
    } else {
        format!("{place}.clone()")
    }
}

/// The fields of a class as its struct has them, the values that it gives them, and whether it has a table of virtual methods.
fn layout<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Fields<'a> {
    let union = node.tag == "union";
    let bases: Vec<(String, String)> = node.bases().iter().map(|b| b.plain_type()).filter(|b| !b.is_empty()).map(|b| (known::base_field(b, ctx), types::map_cpp_type(b, ctx))).collect();
    let virtuals = dispatch::dynamic(node, ctx);
    let mut fields: Vec<(String, String)> = Vec::new();
    if dispatch::makes_table(node, ctx) {
        let name = ctx.known.places.class(node.id).map_or_else(|| ident(node.name()), |c| c.path.clone());
        fields.push(("vptr".into(), format!("*const {name}VTable")));
    }
    fields.extend(bases);
    let mut own = std::collections::HashMap::new();
    for (fname, k) in known::fields_of(node) {
        let fty = field_type(k, ctx);
        let fty = if union && !known::is_plain(&fty) { format!("std::mem::ManuallyDrop<{fty}>") } else { fty };
        if let Some(value) = known::own_value(k) {
            own.insert(fname.clone(), value);
        }
        fields.push((fname, fty));
    }
    (fields, own, virtuals)
}

pub fn draft_class_as<'a>(node: N<'a>, rust_raw_name: &str, ctx: &mut Ctx<'a>) {
    let name = ident(rust_raw_name);
    if !ctx.emitted.insert(format!("class:{}{name}", ctx.scope)) {
        if node.name().is_empty() {
            ctx.deferred.push((name, "unnamed member of several versions of a template".into()));
        }
        return;
    }
    let full = ctx.known.places.class(node.id).map_or_else(|| format!("{}{}", ctx.scope, node.name()), |c| c.full.clone());
    let prefix = format!("{}_", name.trim_start_matches("r#"));
    ctx.within(format!("{full}::"), prefix, |ctx| {
        draft_inner(node, ctx);
        draft_class_body(node, rust_raw_name, name, ctx);
    });
}

fn draft_class_body<'a>(node: N<'a>, rust_raw_name: &str, name: String, ctx: &mut Ctx<'a>) {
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
    let shorts: Vec<String> = node.bases().iter().map(|b| b.plain_type()).filter(|b| !b.is_empty()).map(|b| known::base_short(b, ctx)).collect();
    if !base_names.is_empty() {
        ctx.bases.insert(name.clone(), base_names.clone());
    }

    let dynamic = dispatch::dynamic(node, ctx);
    if dynamic {
        dispatch::write_tables(node, &name, ctx);
    }

    // Emit struct definition.
    let (fields, own, _) = layout(node, ctx);

    ctx.push("#[repr(C)]");
    // Values that Clang did not work out, for this file makes no object of this version.
    let unknown = known::fields_of(node).iter().any(|(_, k)| k.init && known::own_value(k).is_none());
    let shared = !union && fields.iter().any(|(_, t)| t.contains("std::sync::atomic::Atomic"));
    let plain = own.is_empty() && !unknown && !fields.iter().any(|(_, t)| t.starts_with('[') || types::is_span(t)) && !dynamic;
    let copies = if union { None } else { copier(node) };
    let (begins, unseen) = if union { (None, false) } else { beginner(node, ctx) };
    if union || dynamic || ((shared || copies.is_some()) && !plain) {
        // Written by hand below.
    } else if shared || copies.is_some() {
        if begins.is_none() {
            ctx.push("#[derive(Default)]");
        }
    } else if (!own.is_empty() || unknown) || fields.iter().any(|(_, t)| t.starts_with('[') || types::is_span(t)) {
        ctx.push("#[derive(Clone)]");
    } else if !dynamic && begins.is_none() {
        ctx.push("#[derive(Clone, Default)]");
    } else {
        ctx.push("#[derive(Clone)]");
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

    if let Some((new, k)) = &copies {
        // The class says itself how it is copied. Of a version of a template that nobody copies Clang has no body.
        let body = k.inner().iter().any(|c| c.kind == "CompoundStmt");
        let version = ctx.known.places.class(node.id).is_some_and(|c| c.full.contains('<'));
        let value = if body || !version && node.kind != "ClassTemplateSpecializationDecl" { format!("Self::{new}(self)") } else { super::unwritten("a copy of a version that no file copies") };
        ctx.push(format!("impl Clone for {name} {{ fn clone(&self) -> Self {{ {value} }} }}"));
    } else if shared || dynamic {
        let all: Vec<String> = fields.iter().map(|(n, t)| format!("{n}: {}", again(&format!("self.{n}"), t))).collect();
        ctx.push(format!("impl Clone for {name} {{ fn clone(&self) -> Self {{ {}Self {{ {} }}{} }} }}", if dynamic { "let mut this = " } else { "" }, all.join(", "), if dynamic { "; this.cpp_tables(); this" } else { "" }));
    }
    if union && !fields.is_empty() {
        ctx.push(format!("impl Clone for {name} {{ fn clone(&self) -> Self {{ unsafe {{ std::ptr::read(self) }} }} }}"));
        ctx.push(format!("impl std::fmt::Debug for {name} {{ fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {{ f.write_str(\"{name}\") }} }}"));
    }
    // `derive` knows no tables of more than 32 places.
    let table = fields.iter().any(|(n, t)| n == "vptr" || t.starts_with('[') || types::is_span(t));
    if let Some(begins) = begins {
        for line in [&format!("impl Default for {name} {{"), "    fn default() -> Self {", &format!("        {begins}"), "    }", "}", ""] {
            ctx.push(line);
        }
    } else if !fields.is_empty() && (union || table || dynamic || (!own.is_empty() || unknown)) {
        let from = ctx.out.len();
        draft_default(node, &name, &fields, &own, union, ctx);
        // Clang only works out the first values of a version where some file makes one. Another
        // file may, and what it wrote is taken before this.
        if (unknown || unseen) && let Some(line) = ctx.out[from..].iter_mut().find(|l| l.contains("fn default() -> Self {")) {
            *line = line.replacen("{", &format!("{{ {UNSEEN}"), 1);
        }
    }

    // Emit base-class accessor helpers (and Deref/DerefMut for single inheritance so `self.base_field` works directly).
    if !base_names.is_empty() {
        ctx.push(format!("impl {name} {{"));
        ctx.indent += 1;
        for (b, short) in base_names.iter().zip(&shorts) {
            let bfield = format!("base_{short}");
            ctx.push(format!("pub fn as_{short}(&self) -> &{b} {{ &self.{bfield} }}"));
            ctx.push(format!("pub fn as_{short}_mut(&mut self) -> &mut {b} {{ &mut self.{bfield} }}"));
        }
        ctx.indent -= 1;
        ctx.push("}");
        if base_names.len() == 1 {
            let (b, short) = (&base_names[0], &shorts[0]);
            let bfield = format!("base_{short}");
            ctx.push(format!("impl std::ops::Deref for {name} {{ type Target = {b}; fn deref(&self) -> &Self::Target {{ &self.{bfield} }} }}"));
            ctx.push(format!("impl std::ops::DerefMut for {name} {{ fn deref_mut(&mut self) -> &mut Self::Target {{ &mut self.{bfield} }} }}"));
        }
        ctx.push("");
    }

    // Emit methods, constructors, and destructors.
    let mut made = known::made(node);
    let apart = apart(node, ctx);
    if apart {
        made.retain(|(_, k)| !super::templates::is_version(k) && !known::taken_over(k));
    }
    let mut dtor_node: Option<N<'a>> = None;
    let mut method_lines: Vec<String> = Vec::new();

    for (new, k) in &made {
        // One that is only announced here is written where its body stands.
        let here = k.is_defaulted || k.inner().iter().any(|c| c.kind == "CompoundStmt");
        if here && let Some(lines) = draft_ctor(node, k, &name, &fields, &own, union, new, dynamic, ctx) {
            method_lines.extend(lines);
        }
    }
    for k in node.inner() {
        if k.is_implicit || k.is_deleted {
            continue;
        }
        match k.kind {
            "CXXDestructorDecl" => {
                if k.inner().iter().any(|c| c.kind == "CompoundStmt") {
                    dtor_node = Some(*k);
                }
            }
            "FunctionTemplateDecl" if apart => {}
            "CXXMethodDecl" | "CXXConversionDecl" | "FunctionTemplateDecl" => {
                let versions = k.inner().iter().filter(|v| v.kind == "CXXMethodDecl" && super::templates::is_version(v)).copied();
                for m in if k.kind == "FunctionTemplateDecl" { versions.collect() } else { vec![*k] } {
                    if m.inner().iter().any(|c| c.kind == "CompoundStmt") && let Some(lines) = super::templates::with_packs(*k, m, ctx, |ctx| draft_method(m, &name, ctx)) {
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
        draft_dtor(dtor, &name, dynamic, ctx);
    }

    ctx.drafted.push(rust_raw_name.to_owned());
}

/// The call of the constructor that the class has for an object without arguments. C++ runs it for each of them.
/// Of a version of a template, Clang only has it where the file makes such an object: else the second value is true.
fn beginner<'a>(class: N<'a>, ctx: &mut Ctx<'a>) -> (Option<String>, bool) {
    if !ctx.known.places.project {
        return (None, false);
    }
    let found = known::made(class).into_iter().find(|(_, k)| {
        !k.is_defaulted && !super::templates::is_version(k) && !known::taken_over(k)
            && k.inner().iter().filter(|p| p.kind == "ParmVarDecl").all(|p| p.init)
    });
    let Some((new, node)) = found else { return (None, false) };
    let version = class.kind == "ClassTemplateSpecializationDecl" || ctx.known.places.class(class.id).is_some_and(|c| c.full.contains('<'));
    if version && !node.inner().iter().any(|k| k.kind == "CompoundStmt") {
        return (None, true);
    }
    let mut args = Vec::new();
    for (i, p) in node.inner().iter().filter(|p| p.kind == "ParmVarDecl").enumerate() {
        // Another object among them would take the place that was said for this one.
        if !known::is_plain(&types::map_held(p.plain_type(), ctx)) {
            return (None, false);
        }
        let Ok(arg) = known::default_argument(node.id, i, ctx) else { return (None, false) };
        args.push(arg);
    }
    (Some(if args.is_empty() { format!("Self::{new}()") } else { format!("unsafe {{ Self::{new}({}) }}", args.join(", ")) }), false)
}

/// What an object holds when nothing else is said: the values that the class gives, and zeros.
fn draft_default<'a>(class: N<'a>, name: &str, fields: &[(String, String)], own: &std::collections::HashMap<String, N<'a>>, union: bool, ctx: &mut Ctx<'a>) {
    let placed = known::placed_record(class, ctx);
    let old = std::mem::replace(&mut ctx.me, if placed { "(*this)" } else { "this" });
    if placed { write_default_in_place(class, name, fields, own, ctx) } else { write_default(name, fields, own, union, ctx) }
    ctx.me = old;
}

fn write_default_in_place<'a>(class: N<'a>, name: &str, fields: &[(String, String)], own: &std::collections::HashMap<String, N<'a>>, ctx: &mut Ctx<'a>) {
    let said = said_types(class, ctx);
    let mut lines = Vec::new();
    let tables = dispatch::dynamic(class, ctx);
    let bases = usize::from(fields.iter().any(|f| f.0 == "vptr")) + class.bases().iter().filter(|b| !b.plain_type().is_empty()).count();
    for (i, (fname, fty)) in fields.iter().enumerate() {
        if i == bases && tables {
            lines.push("this.cpp_tables();".to_owned());
        }
        let at = format!("&raw mut (*this).{fname}");
        let value = match own.get(fname) {
            _ if fname == "vptr" => Ok("std::ptr::null()".into()),
            Some(value) => value_at(*value, said.get(fname).unwrap_or(&""), at.clone(), ctx),
            None => Ok(default_at(fty, said.get(fname), &at, ctx)),
        };
        match value {
            Ok(v) => lines.push(put(&at, &v, ctx)),
            Err(reason) => {
                ctx.deferred.push((format!("{name}::{fname}"), reason));
                return;
            }
        }
    }
    if tables && bases == fields.len() {
        lines.push("this.cpp_tables();".to_owned());
    }
    ctx.push(format!("impl Default for {name} {{"));
    ctx.push("    fn default() -> Self {");
    for line in makes_in_place(ctx) {
        ctx.push(format!("        {line}"));
    }
    ctx.push("        unsafe {");
    for line in lines {
        ctx.push(format!("            {line}"));
    }
    ctx.push(format!("            {}(this)", ctx.own("cpp_made")));
    ctx.push("        }");
    ctx.push("    }");
    ctx.push("}");
    ctx.push("");
}

fn write_default<'a>(name: &str, fields: &[(String, String)], own: &std::collections::HashMap<String, N<'a>>, union: bool, ctx: &mut Ctx<'a>) {
    let mut set = Vec::new();
    for (fname, fty) in fields {
        let Some(value) = own.get(fname) else { continue };
        match expr::draft_value(value, ctx) {
            Ok(v) => set.push((fname.clone(), wrap(fty, v))),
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
        if fields.iter().any(|f| f.0 == "vptr") || dispatch::real(name, ctx).is_some() {
            ctx.push("        this.cpp_tables();");
        }
    }
    let within = ctx.known.places.project && !set.is_empty();
    if within {
        ctx.push("        unsafe {");
    }
    for (fname, value) in set {
        ctx.push(format!("        {}this.{fname} = {value};", if within { "    " } else { "" }));
    }
    if within {
        ctx.push("        }");
    }
    ctx.push("        this");
    ctx.push("    }");
    ctx.push("}");
    ctx.push("");
}

/// The value of `node`, for an object of the type `said` that will stand at `at`.
pub fn value_at<'a>(node: N<'a>, said: &str, at: String, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let mut of = node;
    while matches!(of.kind, "ExprWithCleanups" | "CXXBindTemporaryExpr" | "MaterializeTemporaryExpr" | "CXXFunctionalCastExpr" | "ImplicitCastExpr" | "ParenExpr" | "CXXDefaultInitExpr") && let [inner] = of.inner() {
        of = *inner;
    }
    let same = matches!(of.kind, "CXXConstructExpr" | "CXXTemporaryObjectExpr") && types::map_cpp_type(&types::strip_cv(of.plain_type()), ctx) == types::map_cpp_type(&types::strip_cv(said), ctx);
    let at = (same && known::placed(said, ctx)).then_some(at);
    let old = std::mem::replace(&mut ctx.place, at);
    let value = expr::draft_value(node, ctx);
    ctx.place = old;
    value
}

/// Calls a constructor. With a place, that is said after everything else is calculated.
fn call_new(path: &str, mut args: Vec<String>, at: Option<String>, ctx: &Ctx<'_>) -> String {
    match (at, args.pop()) {
        (None, last) => { args.extend(last); format!("{path}({})", args.join(", ")) }
        (Some(at), Some(last)) => {
            args.push(format!("{}({last}, {at})", ctx.own("cpp_with")));
            format!("{path}({})", args.join(", "))
        }
        (Some(at), None) => format!("{{ {}({at}); {path}() }}", ctx.own("cpp_place")),
    }
}

/// Puts an object at its place, unless its constructor made it right there.
pub fn put(at: &str, value: &str, ctx: &Ctx<'_>) -> String {
    if value.contains("cpp_with(") || value.contains("cpp_place(") { format!("{}({at}, {value});", ctx.own("cpp_settle")) } else { format!("({at}).write({value});") }
}

/// The start of a function that makes its object where the caller wants it.
fn makes_in_place(ctx: &Ctx<'_>) -> [String; 2] {
    ["let mut __room = std::mem::MaybeUninit::<Self>::uninit();".into(), format!("let this: &mut Self = unsafe {{ &mut *{}(&mut __room) }};", ctx.own("cpp_here"))]
}

/// The type of each field in C++, the parts from the bases first.
fn said_types<'a>(class: N<'a>, ctx: &Ctx<'a>) -> std::collections::HashMap<String, &'a str> {
    class.bases().iter().map(|b| (known::base_field(b.plain_type(), ctx), b.plain_type())).chain(known::fields_of(class).into_iter().map(|(n, k)| (n, k.plain_type()))).collect()
}

/// What a field holds when nothing says it, made at its place.
pub fn default_at(fty: &str, said: Option<&&str>, at: &str, ctx: &Ctx<'_>) -> String {
    let value = types::default_value_for(fty);
    if value == "Default::default()" && said.is_some_and(|s| known::placed(s, ctx)) { format!("{{ {}({at}); {value} }}", ctx.own("cpp_place")) } else { value }
}

fn wrap(ty: &str, value: String) -> String {
    if ty.starts_with("std::mem::ManuallyDrop<") { format!("std::mem::ManuallyDrop::new({value})") } else { value }
}

/// Stands in the first values of a version of a template that this file never makes.
pub const UNSEEN: &str = "/* no file made one here */";

/// The way to a member of an unnamed struct or union, with its type there.
fn inside_unnamed<'a>(class: N<'a>, id: &str, ctx: &Ctx<'a>) -> Option<(String, String)> {
    fn go<'a>(record: N<'a>, id: &str, around: &[&str], ctx: &Ctx<'a>) -> Option<(String, String)> {
        // A member without a name can also be an unused piece of bits, whose type says nothing here.
        let around = [around, &[record.id]].concat();
        known::fields_of(record).into_iter().find_map(|(name, k)| {
            let ty = field_type(k, ctx);
            let wrapped = record.tag == "union" && !known::is_plain(&ty);
            let ty = if wrapped { format!("std::mem::ManuallyDrop<{ty}>") } else { ty };
            if k.id == id {
                return Some((name, ty));
            }
            if !k.name().is_empty() {
                return None;
            }
            // Every version of a template has its own, though all stand at one place of the file.
            let here = types::unnamed_type(k.plain_type());
            let mut own = record.inner().iter().copied().filter(|r| matches!(r.kind, "CXXRecordDecl" | "RecordDecl") && r.complete && r.name().is_empty() && !around.contains(&r.id));
            let own = own.find(|r| known::fields_of(r).iter().any(|(_, f)| f.id == id) || here.is_some() && known::fields_of(r).iter().any(|(_, f)| f.name().is_empty()));
            let of = own.or_else(|| ctx.known.records(k.plain_type()).into_iter().find(|r| !around.contains(&r.id)))?;
            let (below, ty) = go(of, id, &around, ctx)?;
            Some((format!("{name}.{below}"), ty))
        })
    }
    go(class, id, &[], ctx)
}

fn draft_ctor<'a>(
    class: N<'a>,
    node: N<'a>,
    class_name: &str,
    fields: &[(String, String)],
    own: &std::collections::HashMap<String, N<'a>>,
    union: bool,
    fn_name: &str,
    has_vtable: bool,
    ctx: &mut Ctx<'a>,
) -> Option<Vec<String>> {
    let saved = ctx.enter_fn_scope(Some(class_name.to_owned()), false);
    // An object that can know its own address is made where it will stand.
    let place = !union && (known::placed_record(class, ctx) || crate::ast::walk(node).any(|k| k.kind == "CXXThisExpr" && !k.is_implicit));
    (ctx.me, ctx.making) = (if place { "(*this)" } else { "this" }, true);
    let said = said_types(class, ctx);
    let mut params = Vec::new();
    let given: Vec<N<'a>> = node.inner().iter().filter(|k| k.kind == "ParmVarDecl").copied().collect();
    for (idx, p) in given.iter().enumerate() {
        let pname = ctx.param(idx, p, &given[..idx]);
        let pty = types::map_held(p.plain_type(), ctx);
        // The values of the members take from it too.
        let taken = !known::is_plain(&pty) && !types::is_const_qualified(p.plain_type());
        params.push(format!("{}{pname}: {pty}", if taken { "mut " } else { expr::param_mut(p, node.inner().iter().find(|k| k.kind == "CompoundStmt").copied()) }));
    }

    let danger = node.ctor_inits().iter().chain(node.inner()).any(|k| k.kind == "CXXCtorInitializer" && expr::is_unsafe(k, ctx))
        || own.values().any(|v| expr::is_unsafe(v, ctx));
    // Map ctor member initializer expressions by field name (clang places `CXXCtorInitializer` in `inner()`).
    let mut inits = std::collections::HashMap::new();
    let mut deep = Vec::new();
    let pad = "    ".repeat(ctx.indent + 1);
    let sig = format!("{pad}pub fn {fn_name}({}) -> Self {{", params.join(", "));
    let unwritten = |reason: &str| Some(vec![sig.clone(), format!("{pad}    {}", super::unwritten(reason)), format!("{pad}}}")]);
    // `A(const A&) = default;`: Clang only writes down what it does where a file uses it.
    if node.is_defaulted && takes_its_own(node) && let Some(name) = params.first().and_then(|p| p.split(": ").next()) {
        let name = name.trim_start_matches("mut ");
        let value = if given[0].plain_type().ends_with("&&") { format!("std::mem::take(&mut *({name} as *mut Self))") } else { format!("(*({name} as *const Self)).clone()") };
        ctx.leave_fn_scope(saved);
        return Some(vec![sig, format!("{pad}    unsafe {{ {value} }}"), format!("{pad}}}")]);
    }
    // What uses the object itself has to wait until there is one.
    let uses_it = |v: N<'a>| crate::ast::walk(v).any(|k| k.kind == "CXXThisExpr");
    let mut late = std::collections::HashSet::new();
    // `A() : A(1, 2) { … }`: the other constructor makes all of it, then this one goes on.
    let mut other = None;
    for ci in node.ctor_inits().iter().chain(node.inner().iter().filter(|k| k.kind == "CXXCtorInitializer")) {
        let field_name = ci
            .part("anyInit")
            .first()
            .map(|f| f.name())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| ci.name());
        let base = ci.part("baseInit").first().map(|b| known::base_field(b.plain_type(), ctx));
        let unnamed = ci.part("anyInit").first().and_then(|f| ctx.known.fields.get(f.id)).map(|f| f.name.clone());
        let field_name = base.or(unnamed).unwrap_or_else(|| ident(field_name));
        if ci.part("anyInit").is_empty() && ci.part("baseInit").is_empty() && let Some(val) = ci.inner().first() && matches!(expr::bare(val).kind, "CXXConstructExpr") {
            let made = value_at(*val, val.plain_type(), "&raw mut *this".into(), ctx);
            match made {
                Ok(made) => { other = Some(made); break; }
                Err(reason) => {
                    let made = unwritten(&reason);
                    ctx.deferred.push((format!("{class_name}::{class_name}"), reason));
                    ctx.leave_fn_scope(saved);
                    return made;
                }
            }
        }
        // The class's own value is used below, as for a constructor that says nothing.
        let Some(val) = ci.inner().first().filter(|v| v.kind != "CXXDefaultInitExpr" && !field_name.is_empty()) else { continue };
        let known = fields.iter().any(|f| f.0 == field_name);
        let held = ci.part("anyInit").first().map(|f| f.plain_type()).filter(|t| types::held(t).is_some());
        let value = if val.kind == "CXXInheritedCtorInitExpr" {
            known::origin(class, node, ctx).filter(|(said, ..)| !types::map_cpp_type(said, ctx).starts_with(super::library::MODULE)).ok_or("constructor taken over from an unknown one".to_owned()).map(|(said, _, name, _)| {
                let given: Vec<String> = params.iter().map(|p| p.split(": ").next().unwrap_or(p).trim_start_matches("mut ").to_owned()).collect();
                let at = (place && known::placed(said, ctx)).then(|| format!("&raw mut (*this).{field_name}"));
                call_new(&format!("{}::{name}", types::map_cpp_type(said, ctx)), given, at, ctx)
            })
        } else if place && known {
            value_at(*val, said.get(&field_name).unwrap_or(&""), format!("&raw mut (*this).{field_name}"), ctx)
        } else {
            expr::draft_expr(val, ctx)
        };
        match value.map(|v| held.map_or_else(|| v.clone(), |t| expr::address(&v, t))) {
            Ok(rs) if !known && let Some((way, ty)) = ci.part("anyInit").first().and_then(|f| inside_unnamed(class, f.id, ctx)) => {
                deep.push(format!("{}.{way} = {};", ctx.me, wrap(&ty, rs)));
            }
            Ok(rs) if known => {
                if uses_it(*val) {
                    late.insert(field_name.clone());
                }
                inits.insert(field_name, rs);
            }
            result => {
                let reason = result.err().unwrap_or_else(|| "sets a member of an unnamed member".into());
                let made = unwritten(&reason);
                ctx.deferred.push((format!("{class_name}::{class_name}"), format!("{field_name}: {reason}")));
                ctx.leave_fn_scope(saved);
                return made;
            }
        }
    }
    for (fname, value) in own {
        if !inits.contains_key(fname) && !union && other.is_none() {
            let rs = if place { value_at(*value, said.get(fname).unwrap_or(&""), format!("&raw mut (*this).{fname}"), ctx) } else { expr::draft_value(value, ctx) };
            match rs {
                Ok(rs) => {
                    if uses_it(*value) {
                        late.insert(fname.clone());
                    }
                    inits.insert(fname.clone(), rs);
                }
                Err(reason) => {
                    let made = unwritten(&reason);
                    ctx.deferred.push((format!("{class_name}::{class_name}"), format!("{fname}: {reason}")));
                    ctx.leave_fn_scope(saved);
                    return made;
                }
            }
        }
    }

    let mut out = Vec::new();
    out.push(sig.clone());
    if let Some(made) = other {
        if place {
            out.extend(makes_in_place(ctx).iter().map(|l| format!("{pad}    {l}")));
            out.push(format!("{pad}    unsafe {{ {} }}", put("&raw mut *this", &made, ctx)));
        } else {
            out.push(format!("{pad}    let mut this: Self = unsafe {{ {made} }};"));
        }
    } else if union {
        out.push(format!("{pad}    let mut this = Self::default();"));
        for (fname, fty) in fields {
            if let Some(value) = inits.get(fname) {
                out.push(format!("{pad}    this.{fname} = {};", wrap(fty, value.clone())));
            }
        }
    } else if place {
        out.extend(makes_in_place(ctx).iter().map(|l| format!("{pad}    {l}")));
        out.push(format!("{pad}    unsafe {{"));
        let first = fields.iter().position(|f| f.0 != "vptr" && !class.bases().iter().any(|b| known::base_field(b.plain_type(), ctx) == f.0)).unwrap_or(fields.len());
        for (i, (fname, fty)) in fields.iter().enumerate() {
            if i == first && has_vtable {
                out.push(format!("{pad}        this.cpp_tables();"));
            }
            let at = format!("&raw mut (*this).{fname}");
            let value = if fname == "vptr" && has_vtable { "std::ptr::null()".to_owned() } else { inits.get(fname).cloned().unwrap_or_else(|| default_at(fty, said.get(fname), &at, ctx)) };
            out.push(format!("{pad}        {}", put(&at, &value, ctx)));
        }
        if first == fields.len() && has_vtable {
            out.push(format!("{pad}        this.cpp_tables();"));
        }
        out.push(format!("{pad}    }}"));
    } else {
    out.push(format!("{pad}    let mut this = {}Self {{", if danger { "unsafe { " } else { "" }));
    // The order of the fields is the order in which C++ sets them, so all after it wait too.
    let first_late = fields.iter().position(|f| late.contains(&f.0)).unwrap_or(fields.len());
    for (i, (fname, fty)) in fields.iter().enumerate() {
        let val = if fname == "vptr" && has_vtable {
            "std::ptr::null()".to_owned()
        } else if let Some(expr_rs) = inits.get(fname).filter(|_| i < first_late) {
            expr_rs.clone()
        } else {
            match types::default_value_for(fty) {
                // Its own constructor runs below, and only once.
                v if v == "Default::default()" && inits.contains_key(fname) => "unsafe { std::mem::MaybeUninit::zeroed().assume_init() }".into(),
                v => v,
            }
        };
        out.push(format!("{pad}        {fname}: {val},"));
    }
    out.push(format!("{pad}    }}{};", if danger { " }" } else { "" }));
    if has_vtable {
        out.push(format!("{pad}    this.cpp_tables();"));
    }
    for (fname, _) in &fields[first_late..] {
        if let Some(value) = inits.get(fname) {
            // Without a drop of what stood there, which never was an object in C++.
            out.push(format!("{pad}    unsafe {{ {} }}", put(&format!("&raw mut this.{fname}"), value, ctx)));
        }
    }
    }

    if !deep.is_empty() {
        out.push(format!("{pad}    unsafe {{"));
        out.extend(deep.iter().map(|l| format!("{pad}        {l}")));
        out.push(format!("{pad}    }}"));
    }
    if let Some(body) = node.inner().iter().find(|k| k.kind == "CompoundStmt")
        && !body.inner().is_empty()
    {
        let mut bctx = ctx.child();
        bctx.body = true;
        bctx.indent = ctx.indent + 2;
        bctx.current_class = Some(class_name.to_owned());
        if let Err(reason) = stmt::draft_compound(*body, &mut bctx) {
            let made = unwritten(&reason);
            ctx.deferred.push((format!("{class_name}::{class_name}"), reason));
            ctx.leave_fn_scope(saved);
            return made;
        }
        for line in known::guarded(*body, ctx.indent + 2, bctx.out, ctx) {
            out.push(line);
        }
    }
    out.push(format!("{pad}    {}", if place { format!("unsafe {{ {}(this) }}", ctx.own("cpp_made")) } else { "this".into() }));
    out.push(format!("{pad}}}"));
    ctx.leave_fn_scope(saved);
    Some(out)
}

fn draft_dtor<'a>(node: N<'a>, class_name: &str, dynamic: bool, ctx: &mut Ctx<'a>) {
    let body = match node.inner().iter().find(|k| k.kind == "CompoundStmt") {
        Some(b) => *b,
        None => return,
    };
    let saved = ctx.enter_fn_scope(Some(class_name.to_owned()), false);
    let mut bctx = ctx.child();
    bctx.body = true;
    bctx.indent = ctx.indent + 2;
    bctx.current_class = Some(class_name.to_owned());
    match stmt::draft_compound(body, &mut bctx) {
        Ok(()) => {
            ctx.push(format!("impl Drop for {class_name} {{"));
            ctx.push("    fn drop(&mut self) {");
            if dynamic {
                // What was made of it is gone already.
                ctx.push("        self.cpp_tables();");
            }
            let lines = known::guarded(body, ctx.indent + 2, bctx.out, ctx);
            ctx.out.extend(lines);
            ctx.push("    }");
            ctx.push("}");
            ctx.push("");
        }
        Err(reason) => {
            ctx.push(format!("impl Drop for {class_name} {{"));
            ctx.push(format!("    fn drop(&mut self) {{ {} }}", super::unwritten(&reason)));
            ctx.push("}");
            ctx.push("");
            ctx.deferred.push((format!("{class_name}::~{class_name}"), reason));
        }
    }
    ctx.leave_fn_scope(saved);
}

fn draft_method<'a>(node: N<'a>, class_name: &str, ctx: &mut Ctx<'a>) -> Option<Vec<String>> {
    let raw_name = node.name();
    let fn_name = method_name(node.id, raw_name, ctx);
    let body = node.inner().iter().find(|k| k.kind == "CompoundStmt")?;
    // Only inside the class stands that it needs no object.
    let is_static = [Some(node), ctx.known.places.methods.get(ctx.known.first(node.id)).map(|m| m.node)].into_iter().flatten().any(|n| n.is_static || n.storage == "static");
    let is_const = types::keeps(node);
    let ret_raw = crate::compare_cpp::split_fn_signature(node.plain_type())
        .map(|(r, _)| r)
        .unwrap_or("void");
    let ret_ty = types::map_held(&super::given_back(ret_raw, node), ctx);
    let is_void = ret_ty == "()";

    let saved = ctx.enter_fn_scope(Some(class_name.to_owned()), is_const);
    let mut params = Vec::new();
    if !is_static {
        params.push(if is_const { "&self".to_owned() } else { "&mut self".to_owned() });
    }
    let given: Vec<N<'a>> = node.inner().iter().filter(|k| k.kind == "ParmVarDecl").copied().collect();
    for (idx, p) in given.iter().enumerate() {
        let pname = ctx.param(idx, p, &given[..idx]);
        let pty = types::map_held(p.plain_type(), ctx);
        params.push(format!("{}{pname}: {pty}", expr::param_mut(p, node.inner().iter().find(|k| k.kind == "CompoundStmt").copied())));
    }

    let mut bctx = ctx.child();
    bctx.body = true;
    bctx.indent = ctx.indent + 2;
    bctx.current_class = Some(class_name.to_owned());
    bctx.current_method_const = is_const;
    bctx.bases = ctx.bases.clone();
    bctx.template_names = ctx.template_names.clone();

    bctx.gives = types::held(ret_raw).map(|_| ret_raw.to_owned());
    let res = stmt::draft_body(body, !is_void, &mut bctx);
    ctx.leave_fn_scope(saved);

    let pad = "    ".repeat(ctx.indent + 1);
    let sig = if is_void {
        format!("{pad}pub fn {fn_name}({}) {{", params.join(", "))
    } else {
        format!("{pad}pub fn {fn_name}({}) -> {ret_ty} {{", params.join(", "))
    };
    match res {
        Ok(()) => {
            let mut out = vec![sig];
            out.extend(known::guarded(*body, ctx.indent + 2, bctx.out, ctx));
            out.push(format!("{pad}}}"));
            Some(out)
        }
        Err(reason) => {
            let out = vec![sig, format!("{pad}    {}", super::unwritten(&reason)), format!("{pad}}}")];
            ctx.deferred.push((format!("{class_name}::{raw_name}"), reason));
            Some(out)
        }
    }
}

/// `typeid(T).name()`. Clang's listing leaves out the type, so it comes from the file itself.
fn type_name<'a>(node: N<'a>, ctx: &Ctx<'a>) -> Result<String, String> {
    let bytes = std::fs::read(node.begin.file).map_err(|_| "typeid in a file that cannot be read")?;
    let text = String::from_utf8_lossy(bytes.get(node.begin.offset..).unwrap_or_default()).into_owned();
    // In a macro the place is that of the macro.
    let said = text.split(';').next().and_then(|t| t.split_once("typeid(")).and_then(|t| t.1.split_once(").name()")).map(|t| t.0.trim()).filter(|_| node.inner().is_empty()).ok_or("typeid of a value")?;
    let is = ctx.known.places.sugar(said).unwrap_or(said);
    Ok(format!("(b\"{is}\\0\".as_ptr() as *const i8)"))
}

pub fn draft_member_call<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let kids = node.inner();
    let callee = kids.first().ok_or("empty CXXMemberCallExpr")?;
    if let ("name", [of]) = (callee.name(), callee.inner()) && expr::bare(of).kind == "CXXTypeidExpr" {
        return type_name(expr::bare(of), ctx);
    }
    let args = expr::arguments(callee,&kids[1..],ctx)?;
    // `(object->*method)(a)`
    let under = expr::bare(callee);
    if under.kind == "BinaryOperator" && let [object, method] = under.inner() {
        let object_rs = expr::object(*object, under.opcode == "->*", ctx)?;
        let method_rs = expr::draft_expr(method, ctx)?;
        let object_rs = if object_rs == "self" { object_rs } else { format!("unsafe {{ &mut *(&raw const {object_rs}).cast_mut() }}") };
        let mut all = vec![object_rs];
        let said = method.plain_type().split_once("::*)").map(|(_, given)| format!("void {given}")).unwrap_or_default();
        let given = crate::compare_cpp::split_fn_signature(&said).map_or_else(Vec::new, |s| s.1);
        all.extend(args.iter().enumerate().map(|(i, a)| match (given.get(i), kids.get(i + 1)) { (Some(ty), Some(n)) => lent(a, n, ty, ctx), _ => a.clone() }));
        let call = format!("(({method_rs}).unwrap())({})", all.join(", "));
        return Ok(if matches!(node.category, "lvalue" | "xvalue") { format!("(*{call})") } else { call });
    }
    if callee.kind == "MemberExpr" {
        let base = callee.inner().first().ok_or("empty MemberExpr callee")?;
        let base_rs = expr::object(*base, callee.arrow, ctx)?;
        let mname = callee.name();
        if mname.starts_with("operator ") && base.plain_type().contains("(lambda at ") {
            // To a pointer to a function.
            let made = expr::bare(base);
            return if made.kind == "LambdaExpr" { super::templates::draft_closure(made, ctx).map(|c| format!("Some({c})")) } else if types::lambda(base.plain_type(), ctx).is_some() { Err("pointer to a lambda that was kept".into()) } else { Ok(base_rs) };
        }
        // The library would ask the object for the method that does the work, and a class of the project has its own.
        if let Some(asked) = super::crypto::asks(mname).filter(|_| !ctx.known.places.methods.contains_key(ctx.known.first(callee.decl_id))) {
            let mut object = *base;
            while matches!(object.kind, "ImplicitCastExpr" | "ParenExpr") && let [inner] = object.inner() {
                object = *inner;
            }
            let class = types::strip_cv(object.plain_type().trim_end_matches(['*', '&', ' ']));
            let own = ctx.known.records(&class).into_iter().flat_map(|r| r.inner().iter().copied()).find(|m| m.kind == "CXXMethodDecl" && m.name() == asked);
            if let Some(own) = own && ctx.known.places.methods.contains_key(ctx.known.first(own.id)) {
                let place = expr::object(object, callee.arrow, ctx)?;
                return Ok(format!("{place}.{}({})", method_name(own.id, asked, ctx), args.join(", ")));
            }
        }
        // A method that a type of the library has from a part of itself is still its own.
        let whole = whole(*base, ctx);
        let base_rs = if std::ptr::eq(whole.kind, base.kind) && whole.kind != "ImplicitCastExpr" || whole.cast == base.cast && whole.plain_type() == base.plain_type() { base_rs } else { expr::object(whole, callee.arrow, ctx)? };
        let own_type = types::strip_cv(whole.plain_type().trim_end_matches(['*', '&', ' ']));
        if mname == "what" && expr::bare(base).refers().is_some_and(|r| ctx.caught.contains(r.id)) {
            return Ok(format!("{}.as_ptr()", crate::types::ident(expr::bare(base).refers().map_or("", |r| r.name()))));
        }
        if mname.starts_with('~') {
            return Ok(format!("std::ptr::drop_in_place(&raw mut {base_rs})"));
        }
        if matches!(mname, "shared_from_this" | "weak_from_this") && kids.len() == 1 && let Some(of) = types::strip_cv(base.plain_type().trim_end_matches(['*', '&', ' '])).strip_prefix("std::enable_shared_from_this<").and_then(|t| t.strip_suffix('>')) {
            let mut object = *base;
            while object.kind == "ImplicitCastExpr" && let [inner] = object.inner() {
                object = *inner;
            }
            let at = expr::draft_expr(object, ctx)?;
            let class = types::strip_cv(object.plain_type().trim_end_matches(['*', '&', ' ']));
            let own = types::map_cpp_type(&class, ctx);
            let at = if callee.arrow { format!("({at}) as *mut {own}") } else { format!("(&raw const {at}).cast_mut()") };
            let at = if class == of { at } else { format!("({})({at})", step(&class, of, ctx)?) };
            return Ok(format!("{}::from_this({at}){}", ctx.own("CppShared"), if mname.starts_with("weak") { ".weak()" } else { "" }));
        }
        let ty = shown(whole, ctx).unwrap_or_else(|| types::map_cpp_type(&own_type, ctx));
        let base_rs = if base_rs == "Default::default()" { format!("<{ty}>::default()") } else { base_rs };
        if own_type.trim_start_matches("const ").starts_with("std::") {
            if args.is_empty() && ty.starts_with("Vec<") && super::wide::kind(&own_type).is_some() && matches!(mname, "data" | "begin" | "end" | "cbegin" | "cend" | "c_str") {
                let fixed = types::is_const_qualified(base.plain_type()) || mname.starts_with('c');
                let far = if mname.ends_with("end") { format!(".wrapping_add({base_rs}.len())") } else { String::new() };
                return Ok(format!("{}(&{base_rs}){}{far}", ctx.own("cpp_wide"), if fixed { "" } else { ".cast_mut()" }));
            }
            // What is made for the list, or moved into it, is not copied: some things have no copy.
            if mname == "push_back" && ty.starts_with("Vec<") && let ([value], Some(from)) = (args.as_slice(), kids.get(1)) {
                return Ok(format!("{{ let __v = {}; {base_rs}.push(__v) }}", taken(value, *from)));
            }
            if let Some(done) = super::library::idiom(&base_rs, types::is_const_qualified(base.plain_type()), &ty, mname, &args, ctx) {
                return Ok(done);
            }
        }
        if ctx.known.places.project && !ctx.known.places.methods.contains_key(ctx.known.first(callee.decl_id)) && !ctx.known.places.own.contains(callee.decl_id) {
            // A class of the project that is made of one of our types: a part of that which has no type here is that too.
            let part = if ty.starts_with(super::library::MODULE) { made_of(whole, ctx) } else { None };
            let (base_rs, ty) = match part {
                Some(of) => (format!("(*((&raw const {base_rs}) as *mut {of}))"), of),
                None => (base_rs, ty),
            };
            let own = super::streams::is(&ty); // it knows itself what C++ would add
            let given: Vec<(String, N<'a>)> = args.into_iter().zip(kids[1..].iter().copied()).filter(|(_, n)| !own || n.kind != "CXXDefaultArgExpr").collect();
            return Ok(super::library::method((&base_rs, &ty, whole), mname, &given, node, ctx));
        }
        let method = method_name(callee.decl_id, mname, ctx);
        let own = ctx.known.places.methods.get(ctx.known.first(callee.decl_id));
        if mname == "operator=" && own.is_some_and(|m| m.node.is_implicit) && let [from] = args.as_slice() {
            return Ok(format!("{base_rs} = (*{from}).clone()")); // the compiler's own copying
        }
        let call = if let Some(call) = dispatch::call(callee, base, &base_rs, &args, ctx) {
            call
        } else if let Some(path) = own.filter(|m| m.node.is_static || m.node.storage == "static").and_then(|_| ctx.known.places.value(ctx.known.first(callee.decl_id))) {
            format!("{path}({})", args.join(", "))
        } else {
            // The arguments use the object before the method gets it.
            let first = base_rs.trim_start_matches(['(', '*']).split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default();
            let both = !first.is_empty() && args.iter().any(|a| a.contains('(') && a.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == first));
            if both && (callee.arrow || base.category != "prvalue") && !base_rs.ends_with(')') {
                format!("(unsafe {{ &mut *(&raw const {base_rs}).cast_mut() }}).{method}({})", args.join(", "))
            } else {
                format!("{base_rs}.{method}({})", args.join(", "))
            }
        };
        Ok(if own.is_some() && matches!(node.category, "lvalue" | "xvalue") { format!("(*{call})") } else { call })
    } else {
        Ok(format!("{}({})", expr::draft_expr(callee, ctx)?, args.join(", ")))
    }
}

pub fn draft_operator_call<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    // What an operator of a library does, it does with the whole object.
    let kids: Vec<N<'a>> = node.inner().iter().enumerate().map(|(i, k)| if i == 0 { *k } else { whole(*k, ctx) }).collect();
    let kids = kids.as_slice();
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
    if let [left, right] = &kids[1..] && let Some(done) = draft_tied(op_str, left, right, ctx) {
        return done;
    }
    if op_str == "operator()" && let Some(done) = super::library::over(&kids[1..], node, ctx) {
        return done;
    }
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
    if op_str == "operator()" && !args.is_empty() && types::map_cpp_type(&types::strip_cv(whole(kids[1], ctx).plain_type()), ctx).starts_with(types::FUNCTION) {
        let call = format!("({}.as_ref().unwrap())({})", args[0], expr::arguments(kids[0], &kids[2..], ctx)?.join(", "));
        return Ok(if matches!(node.category, "lvalue" | "xvalue") { format!("(*{call})") } else { call });
    }
    if let Some(done) = super::archive::operator(op_str, &kids[1..], &args, ctx) {
        return Ok(done);
    }
    // `(a <=> b) < 0`
    if let [a, b] = &kids[1..] && matches!(op_str, "operator<" | "operator>" | "operator<=" | "operator>=" | "operator==" | "operator!=") {
        let order = |n: N<'a>| whole(n, ctx).plain_type().trim_end_matches([' ', '&']).ends_with("_ordering");
        if order(*a) || order(*b) {
            let side = |n: N<'a>, said: &str| if order(n) { said.to_owned() } else { "0f32".to_owned() };
            return Ok(format!("(({}) {} ({}))", side(*a, &args[0]), &op_str[8..], side(*b, &args[1])));
        }
    }
    // An empty function or pointer.
    if matches!(op_str, "operator==" | "operator!=") && let [a, b] = &kids[1..] {
        let kind = |n: N<'a>| types::map_cpp_type(&types::strip_cv(whole(n, ctx).plain_type().trim_end_matches(['&', ' '])), ctx);
        let nothing = |n: N<'a>| n.plain_type().ends_with("nullptr_t") || expr::bare(n).kind == "CXXNullPtrLiteralExpr";
        let one = if nothing(*b) { Some((0, *a)) } else if nothing(*a) { Some((1, *b)) } else { None };
        if let Some((i, other)) = one {
            let not = if op_str == "operator!=" { "!" } else { "" };
            let kind = kind(other);
            if kind.starts_with("Option<") {
                return Ok(format!("({not}{}.is_none())", args[i]));
            }
            if types::smart(&kind).is_some() {
                return Ok(format!("({not}{}.get().is_null())", args[i]));
            }
        }
    }
    // Each version of a lambda with `auto` stands under its own name.
    if op_str == "operator()" && let Some(name) = target.and_then(|t| ctx.said_as.get(t.id)).cloned() {
        let call = format!("{name}({})", expr::arguments(kids[0], &kids[2..], ctx)?.join(", "));
        return Ok(if matches!(node.category, "lvalue" | "xvalue") { format!("(*{call})") } else { call });
    }
    let own = target.and_then(|t| ctx.known.places.methods.get(ctx.known.first(t.id)));
    // Clang writes the body of a `<=>` that C++ gives by itself.
    let own = own.is_some_and(|m| !m.node.is_implicit && (!m.node.is_defaulted || op_str == "operator<=>" && m.node.inner().iter().any(|k| k.kind == "CompoundStmt")));
    if op_str == "operator()" && let Some(first) = kids.get(1) {
        let ty = types::map_cpp_type(&types::strip_cv(first.plain_type().trim_end_matches(['&', ' '])), ctx);
        if super::streams::is(&ty) {
            args.truncate(kids.iter().skip(1).filter(|k| k.kind != "CXXDefaultArgExpr").count());
            let rest: Vec<(String, N<'a>)> = args[1..].iter().cloned().zip(kids[2..].iter().copied()).collect();
            return Ok(super::library::method((&args[0], &ty, *first), op_str, &rest, node, ctx));
        }
    }
    if op_str == "operator()" && !args.is_empty() && !own {
        // An object of a library that can be called.
        let ty = types::map_cpp_type(&types::strip_cv(kids[1].plain_type().trim_end_matches(['&', ' '])), ctx);
        if ctx.known.places.project && (ty.starts_with(super::library::MODULE) || super::crypto::is(&ty)) {
            let given: Vec<(String, N<'a>)> = args[1..].iter().cloned().zip(kids[2..].iter().copied()).collect();
            return Ok(super::library::method((&args[0], &ty, kids[1]), op_str, &given, node, ctx));
        }
        let closure = if args[0].starts_with("move |") || args[0].starts_with('{') { format!("({})", args[0]) } else { args[0].clone() };
        // `[](const auto& all)` takes the place.
        let says = target.and_then(|t| crate::compare_cpp::split_fn_signature(t.plain_type())).map_or(vec![], |s| s.1);
        let given: Vec<String> = args[1..].iter().zip(&kids[2..]).enumerate().map(|(i, (a, k))| match says.get(i) {
            Some(p) if kids[1].plain_type().contains("(lambda at ") => lent(a, k, p, ctx),
            _ => a.clone(),
        }).collect();
        return Ok(format!("{closure}({})", given.join(", ")));
    }
    if own {
        let given: Vec<String> = args[1..].iter().zip(&kids[2..]).zip(parameters(target.map_or("", |t| t.id), ctx)).map(|((a, k), p)| lent(a, k, p, ctx)).collect();
        let id = target.map_or("", |t| t.id);
        let asked = if expr::is_made(kids[1]) { None } else { dispatch::asked(id, &args[0], &given, ctx) };
        // Both may change the object, which C++ allows.
        let both = args[0].trim_start_matches(['(', '*']).starts_with("self.") && !args[0].ends_with(')') && given.iter().any(|a| a.contains("self."));
        let object = if both { format!("(unsafe {{ &mut *(&raw const {}).cast_mut() }})", args[0]) } else { args[0].clone() };
        let object = if is_field(&object) && given.iter().any(|a| a.contains("self.")) { format!("(unsafe {{ &mut *(&raw const {object}).cast_mut() }})") } else { object };
        let call = asked.unwrap_or_else(|| format!("{object}.{}({})", method_name(id, op_str, ctx), given.join(", ")));
        return Ok(if matches!(node.category, "lvalue" | "xvalue") { format!("(*{call})") } else { call });
    }
    if let Some(path) = target.filter(|t| t.kind == "FunctionDecl").and_then(|t| ctx.known.places.value(t.id)).cloned() {
        let given = expr::arguments(kids[0], &kids[1..], ctx)?;
        let call = format!("{path}({})", given.join(", "));
        return Ok(if matches!(node.category, "lvalue" | "xvalue") { format!("(*{call})") } else { call });
    }
    if let [left, right] = &kids[1..] {
        let smart = [*left, *right].map(|n| types::smart(&types::map_cpp_type(&types::strip_cv(n.plain_type().trim_end_matches(['&', ' '])), ctx)).is_some());
        if op_str == "operator=" && smart[0] {
            let ty = types::map_cpp_type(&types::strip_cv(left.plain_type()), ctx);
            return Ok(format!("{} = {}", args[0], pointer(&ty, left.plain_type(), *right, ctx)?));
        }
        if matches!(op_str, "operator==" | "operator!=") && smart.contains(&true) {
            let not = if op_str == "operator!=" { "!" } else { "" };
            let at = |i: usize| if smart[i] { format!("{}.get()", args[i]) } else { args[i].clone() };
            return Ok(match args.iter().position(|a| a.starts_with("std::ptr::null")) {
                Some(i) => format!("({not}{}.is_null())", at(1 - i)),
                None => format!("({not}({}.cast::<()>() == {}.cast::<()>()))", at(0), at(1)),
            });
        }
    }
    if let [left, right] = &kids[1..] && op_str == "operator=" {
        let to = types::map_cpp_type(&types::strip_cv(left.plain_type()), ctx);
        if super::variants::is(&to) {
            return Ok(format!("{} = {}", args[0], super::variants::made(&to, *right, ctx)?));
        }
        if expr::bare(right).kind == "CXXStdInitializerListExpr" && (to.starts_with("Vec<") || to.starts_with("std::collections::VecDeque<") || super::keys::kind(&to).is_some()) {
            return Ok(format!("{} = <{to}>::from({})", args[0], args[1].strip_prefix("Vec::from(").and_then(|a| a.strip_suffix(')')).unwrap_or(&args[1])));
        }
    }
    if let [left, right] = &kids[1..] && matches!(op_str, "operator==" | "operator!=") {
        let said = [*left, *right].map(|k| types::strip_cv(k.plain_type().trim_end_matches(['&', ' '])));
        let is = said.clone().map(|s| types::map_cpp_type(&s, ctx));
        for i in [0, 1] {
            if is[i].starts_with("Option<") && is[1 - i].ends_with("nullopt_t") {
                return Ok(format!("({}({}).is_none())", if op_str == "operator!=" { "!" } else { "" }, args[i]));
            }
            // An empty one is equal to no value.
            if is[i].starts_with("Option<") && !is[i].starts_with(types::FUNCTION) && !is[1 - i].starts_with("Option<") && !is[1 - i].ends_with("nullopt_t") && args[1 - i] != "None" {
                return Ok(format!("(({}) {} ({}))", args[i], &op_str[8..], argument(kids[2 - i], &said[i], ctx)?));
            }
        }
    }
    if args.len() == 2 && matches!(op_str, "operator==" | "operator!=" | "operator+")
        && kids[1..].iter().any(|k| matches!(types::map_cpp_type(&types::strip_cv(k.plain_type().trim_end_matches(['&', ' '])), ctx).as_str(), "String" | "&'static str"))
        && let [Some(a), Some(b)] = [1, 2].map(|i| text(kids[i], &args[i - 1], ctx)) {
        return Ok(match op_str {
            "operator+" => format!("format!(\"{{}}{{}}\", {a}, {b})"),
            _ => format!("(({a})[..] {} ({b})[..])", &op_str[8..]),
        });
    }
    let strange = |n: N<'a>| {
        let ty = types::map_cpp_type(&types::strip_cv(n.plain_type()), ctx);
        ty.starts_with(super::library::MODULE) || matches!(super::keys::own_name(&ty), Some("CppTime" | "CppWhen" | "CppSpan" | "CppSpans" | "CppSpanMap" | "CppBits" | "CppBit"))
    };
    // One bit of a set is no place that Rust can write to, and wide texts are compared with what is another type here.
    let of = |n: N<'a>| types::map_cpp_type(&types::strip_cv(n.plain_type().trim_end_matches(['&', ' '])), ctx);
    let other = args.len() == 2 && (super::keys::own_name(&of(kids[1])) == Some("CppBit")
        || kids[1..].iter().any(|k| super::wide::kind(&types::strip_cv(k.plain_type().trim_end_matches(['&', ' ']))).is_some()) && (of(kids[1]) != of(kids[2]) || op_str == "operator+"));
    if args.len() == 2 && !other && !(op_str != "operator=" && kids[1..].iter().any(|k| strange(*k))) {
        let to = types::map_cpp_type(&types::strip_cv(kids[1].plain_type()), ctx);
        if op_str == "operator=" && to.starts_with(types::FUNCTION) {
            return Ok(format!("{} = {}", args[0], function(&to, kids[2], &args[1], ctx)));
        }
        let walks = to.starts_with('*') && !types::is_span(&to);
        // A text gets letters from a pointer, or one letter.
        if matches!(op_str, "operator=" | "operator+=") && matches!(to.as_str(), "String" | "&'static str")
            && types::map_cpp_type(&types::strip_cv(kids[2].plain_type()), ctx) != to && let Some(from) = text(kids[2], &args[1], ctx) {
            return Ok(match (op_str, to.as_str()) {
                ("operator=", "String") => format!("{} = ({from}).to_string()", args[0]),
                ("operator=", _) if from.contains("CStr") => format!("{} = {from}", args[0]),
                ("operator=", _) => format!("{} = {from}", args[0]),
                _ => format!("{{ let __t = ({from}).to_string(); {}.push_str(&__t); }}", args[0]),
            });
        }
        if op_str == "operator+=" && to == "String" {
            return Ok(format!("{{ let __t = ({}).clone(); {}.push_str(&__t); }}", args[1], args[0]));
        }
        match op_str {
            "operator=" if super::keys::atomic(&to) => {}
            // Two iterators have a distance, and one with a number is another place.
            "operator-" if walks && types::map_cpp_type(&types::strip_cv(kids[2].plain_type()), ctx).starts_with('*') => {
                let of = to.trim_start_matches("*const ").trim_start_matches("*mut ");
                return Ok(format!("(unsafe {{ ({} as *const {of}).offset_from({} as *const {of}) }} as i64)", args[0], args[1]));
            }
            "operator-" if walks => return Ok(format!("{}.wrapping_offset(-(({}) as isize))", args[0], args[1])),
            "operator+" if walks => return Ok(format!("{}.wrapping_offset(({}) as isize)", args[0], args[1])),
            "operator=" if of_option(kids[1], ctx).is_some_and(|t| types::map_cpp_type(kids[2].plain_type(), ctx) != format!("Option<{t}>")) && args[1] != "None" => {
                let t = of_option(kids[1], ctx).unwrap_or_default();
                let value = if known::is_plain(&t) && !t.starts_with('[') { format!("({}) as {t}", args[1]) } else { taken(&args[1], kids[2]) };
                return Ok(format!("{} = Some({value})", args[0]));
            }
            // An object of a library that takes a number or something else.
            "operator=" if ctx.known.places.project && to.starts_with(super::library::MODULE) && !to.contains('<') && types::map_cpp_type(&types::strip_cv(kids[2].plain_type().trim_end_matches(['&', ' '])), ctx) != to =>
                return Ok(super::library::method((&args[0], &to, kids[1]), op_str, &[(args[1].clone(), kids[2])], node, ctx)),
            "operator=" => return Ok(format!("{} = {}", args[0], taken(&args[1], kids[2]))),
            "operator-" if super::keys::place(&to).is_some() && super::keys::place(&types::map_cpp_type(&types::strip_cv(kids[2].plain_type()), ctx)).is_some() => return Ok(format!("({}).until({})", args[1], args[0])),
            "operator-" if super::keys::place(&to).is_some() => return Ok(format!("({}).by(-(({}) as i64))", args[0], args[1])),
            "operator+" if super::keys::place(&to).is_some() => return Ok(format!("({}).by(({}) as i64)", args[0], args[1])),
            "operator+" => return Ok(format!("({}).op_add({})", args[0], args[1])),
            "operator-" => return Ok(format!("({}).op_sub({})", args[0], args[1])),
            "operator*" => return Ok(format!("({}).op_mul({})", args[0], args[1])),
            "operator==" | "operator!=" if ctx.known.places.project && let Some(same) = super::keys::same(kids[1], kids[2], &args[0], &args[1], ctx) => return Ok(if op_str == "operator==" { same } else { format!("(!{same})") }),
            // `iterator == const_iterator`
            "operator==" | "operator!=" if let Some((of, _)) = expr::pointee(&to) && let is = types::map_cpp_type(&types::strip_cv(kids[2].plain_type().trim_end_matches(['&', ' '])), ctx)
                && is != to && expr::pointee(&is).is_some_and(|p| p.0 == of) =>
                return Ok(format!("(({}) as *const {of}) {} (({}) as *const {of})", args[0], &op_str[8..], args[1])),
            "operator==" => return Ok(format!("({}) == ({})", args[0], args[1])),
            "operator!=" => return Ok(format!("({}) != ({})", args[0], args[1])),
            "operator[]" if (to.starts_with("Vec<") || to.starts_with('[')) && let Some(place) = expr::first_the_index(kids[1], &args[1], ctx) => return place,
            "operator[]" if !super::streams::is(&to) && !to.starts_with('*') && to != "String" && to != "&'static str" && super::keys::kind(&to).is_none() && !to.contains("library::") => return Ok(format!("({})[({}) as usize]", args[0], args[1])),
            _ => {}
        }
    }
    if object == 1 && let Some((of, given)) = kids[1..].split_first() {
        let of = whole(*of, ctx);
        let ty = types::map_cpp_type(&types::strip_cv(of.plain_type()), ctx);
        if let Some(done) = super::library::idiom(&args[0], types::is_const_qualified(of.plain_type()), &ty, op_str, &args[1..], ctx) {
            return Ok(done);
        }
        if ctx.known.places.project && !target.is_some_and(|t| ctx.known.places.own.contains(t.id)) {
            let given: Vec<(String, N<'a>)> = args[1..].iter().cloned().zip(given.iter().copied()).collect();
            return Ok(super::library::method((&args[0], &ty, of), op_str, &given, node, ctx));
        }
    } else if let Some(path) = super::library::function(callee, &kids[1..], Some(node), ctx) {
        let call = format!("{path}({})", expr::arguments(kids[0], &kids[1..], ctx)?.join(", "));
        return Ok(if matches!(node.category, "lvalue" | "xvalue") { format!("(*{call})") } else { call });
    }
    let method = method_name(target.map_or("", |t| t.id), op_str, ctx);
    if args.is_empty() {
        Ok(format!("{method}()"))
    } else if args[1..].iter().any(|a| a.contains("self.")) && args[0].trim_start_matches(['(', '*']).starts_with("self.")
        && (!args[0].ends_with(')') || is_field(&args[0])) {
        // Both may change the object, which C++ allows.
        Ok(format!("(unsafe {{ &mut *(&raw const {}).cast_mut() }}).{method}({})", args[0], args[1..].join(", ")))
    } else {
        Ok(format!("{}.{method}({})", args[0], args[1..].join(", ")))
    }
}

/// `(*self.part)`, a part of a union or one that is never dropped.
fn is_field(place: &str) -> bool {
    place.strip_prefix("(*self.").and_then(|a| a.strip_suffix(')')).is_some_and(|a| !a.contains(['(', ')']))
}

/// The name of a method, which has a number when its class has several of that name.
pub(super) fn method_name<'a>(id: &str, raw: &str, ctx: &Ctx<'a>) -> String {
    ctx.known.places.methods.get(ctx.known.first(id)).map_or_else(|| known::function_name(raw), |m| m.name.clone())
}

/// The types of the parameters, as C++ writes them.
pub fn parameters<'a>(id: &str, ctx: &Ctx<'a>) -> Vec<&'a str> {
    let node = ctx.known.places.methods.get(ctx.known.first(id)).map(|m| m.node);
    node.map_or_else(Vec::new, |n| n.inner().iter().filter(|p| p.kind == "ParmVarDecl").map(|p| p.plain_type()).collect())
}

/// An argument for a parameter that is a reference.
pub fn lent<'a>(arg: &str, node: N<'a>, ty: &str, ctx: &Ctx<'a>) -> String {
    super::library::same(ty, node.plain_type(), ctx);
    if ty.trim_end().ends_with('&') && types::lambda(node.plain_type().trim_end_matches(['&', ' ']), ctx).is_some() {
        return if expr::is_made(node) { arg.to_owned() } else { format!("({arg}).clone()") };
    }
    if types::held(ty).is_none() {
        return arg.to_owned();
    }
    // `const char (&)[5]` from a text that stands there.
    if let Some(text) = expr::literal_text(expr::bare(node)).filter(|_| expr::bare(node).kind == "StringLiteral" && ty.contains("[")) {
        return format!("({} as {})", expr::c_string(&text, "*const i8"), types::map_held(ty, ctx));
    }
    if !expr::is_made(node) {
        return expr::address(arg, ty);
    }
    // A value that is made for the call lives until the call is over.
    let target = types::map_held(ty, ctx);
    // A bare number would become an `i32` here.
    let class = target.strip_prefix("*mut ").or_else(|| target.strip_prefix("*const ")).unwrap_or(&target);
    let arg = if super::known::is_plain(class) && class != "bool" { format!("({arg}) as {class}") } else { arg.to_owned() };
    format!("(&{}({arg}) as {target})", if target.starts_with("*mut ") { "mut " } else { "" })
}

/// The name of a function, which Rust does not need a pointer for.
fn is_function(node: N<'_>) -> bool {
    expr::bare(node).refers().is_some_and(|r| r.kind == "FunctionDecl")
}

/// A lock, a thread or a time.
fn waits<'a>(kind: &str, ty: &str, said: &str, parts: &[N<'a>], ctx: &mut Ctx<'a>) -> Result<String, String> {
    let args: Vec<N<'a>> = parts.iter().filter(|a| a.kind != "CXXDefaultArgExpr").copied().collect();
    let kinds: Vec<String> = args.iter().map(|a| types::map_cpp_type(&types::strip_cv(a.plain_type().trim_end_matches(['&', ' '])), ctx)).collect();
    match (kind, args.as_slice()) {
        (_, []) => return Ok(format!("<{ty}>::default()")),
        (_, [one]) if kinds[0] == ty => return Ok(taken(&expr::draft_expr(one, ctx)?, *one)),
        ("CppLock", _) => {
            let (mut on, mut how) = (Vec::new(), 0);
            for (a, k) in args.iter().zip(&kinds) {
                if *k == ctx.own("CppMutex") {
                    let value = expr::draft_expr(a, ctx)?;
                    on.push(format!("(&raw const {value}).cast_mut()"));
                } else {
                    how = if k.contains("defer_lock") { 1 } else if k.contains("try_to_lock") { 2 } else if k.contains("adopt_lock") { 3 } else { return Err("lock made from something else".into()) };
                }
            }
            return Ok(format!("{ty}::new(vec![{}], {}, {how})", on.join(", "), said.contains("shared_lock<")));
        }
        ("CppCount", [one]) => return Ok(format!("{ty}::new(({}) as i64)", expr::draft_expr(one, ctx)?)),
        ("CppAtomic", [one]) => return Ok(format!("<{ty}>::new({})", taken(&expr::draft_expr(one, ctx)?, *one))),
        ("CppStopCall", [stop, call]) => {
            let (on, value) = (expr::draft_expr(stop, ctx)?, expr::draft_expr(call, ctx)?);
            return Ok(format!("{}::new(&{on}, {})", ctx.own("CppStopCall"), function(&format!("{}()>>", types::FUNCTION), *call, &value, ctx)));
        }
        ("CppRef", [one]) => return Ok(format!("{}(&raw const {} as *mut _)", ctx.own("CppRef"), expr::draft_expr(one, ctx)?)),
        ("CppTime", [one]) if known::is_plain(&kinds[0]) => {
            let rep = ty.split_once("CppTime<").and_then(|(_, t)| t.split(',').next()).unwrap_or("i64").to_owned();
            return Ok(format!("{}(({}) as {rep})", ty.replacen('<', "::<", 1), expr::draft_expr(one, ctx)?));
        }
        ("CppTime", [one]) if kinds[0].contains("CppTime<") => return Ok(format!("{{ let __time: {ty} = ({}).cast(); __time }}", expr::draft_expr(one, ctx)?)),
        ("CppWhen", [one]) if kinds[0].contains("CppTime<") => return Ok(format!("{}(({}).cast())", ctx.own("CppWhen"), expr::draft_expr(one, ctx)?)),
        ("CppWhen", [one]) if kinds[0].contains("CppWhen<") => return Ok(format!("{}(({}).0.cast())", ctx.own("CppWhen"), expr::draft_expr(one, ctx)?)),
        ("CppThread", [run, rest @ ..]) => {
            let run_rs = taken(&expr::draft_expr(run, ctx)?, *run);
            let kept = run_rs.trim_start_matches('(').starts_with("Some(") || kinds[0].starts_with("Option<");
            let call = kinds[0].starts_with(types::FUNCTION);
            let says = ctx.known.places.lambdas.get(types::strip_cv(run.plain_type().trim_end_matches(['&', ' '])).as_str()).copied().flatten().unwrap_or(run.plain_type());
            let stops = says.contains("stop_token");
            let mut lines = vec![format!("let __run = {run_rs};")];
            let mut given = Vec::new();
            if stops {
                given.push("__stop".to_owned());
            }
            for (i, a) in rest.iter().enumerate() {
                let value = expr::draft_expr(a, ctx)?;
                lines.push(format!("let __a{i} = {};", if known::is_plain(&kinds[i + 1]) { value } else { taken(&value, *a) }));
                // The object of a method.
                given.push(if i == 0 && run.plain_type().contains("::*") { format!("&mut *__a{i}") } else { format!("__a{i}") });
            }
            let run = if types::function_type(run.plain_type()) || is_function(*run) { "(__run)" } else if call { "(__run.as_ref().unwrap())" } else if kept { "(__run.unwrap())" } else { "(__run)" };
            return Ok(format!("{{ {} {ty}::start({}, move |__stop| {{ #[allow(unused_unsafe)] unsafe {{ {run}({}); }} }}) }}", lines.join(" "), said.ends_with("jthread"), given.join(", ")));
        }
        _ => {}
    }
    let args = args.iter().map(|a| expr::draft_expr(a, ctx)).collect::<Result<Vec<_>, _>>()?;
    Ok(super::library::construct(ty, parts, &args, ctx))
}

/// `emplace_back(a, b)` makes the element in its place. Here it is made first and then put there.
pub fn emplaced<'a>(ty: &str, name: &str, args: &[(String, N<'a>)], of: N<'a>, ctx: &mut Ctx<'a>) -> Option<Vec<(String, String)>> {
    if !(name.starts_with("emplace") || name == "try_emplace") {
        return None;
    }
    // `std::optional<T>::emplace(a, b)`
    if let Some(elem) = ty.strip_prefix("Option<").and_then(|t| t.strip_suffix('>')).filter(|t| !t.starts_with("fn(") && !t.starts_with("std::sync::Arc<")) {
        if matches!(args, [one] if types::map_cpp_type(one.1.plain_type(), ctx) == elem) || known::is_plain(elem) && !elem.starts_with('[') && args.len() < 2 {
            return None;
        }
        let said = types::strip_cv(of.plain_type().trim_end_matches(['*', '&', ' ']));
        let says = said.split_once('<')?.1.strip_suffix('>')?.trim().to_owned();
        let nodes: Vec<N<'a>> = args.iter().map(|a| a.1).collect();
        let made = if args.is_empty() { types::default_value_for(elem) } else { made_object(&says, elem, &nodes, ctx).ok()? };
        return Some(vec![(made, elem.to_owned())]);
    }
    let (kind, held) = super::keys::kind(ty).map(|(k, a)| (k.to_owned(), a.into_iter().map(str::to_owned).collect::<Vec<_>>())).or_else(|| {
        let of = ty.strip_prefix("Vec<").or_else(|| ty.strip_prefix("std::collections::VecDeque<"))?.strip_suffix('>')?;
        Some(("Vec".into(), vec![of.to_owned()]))
    })?;
    let said = types::strip_cv(of.plain_type().trim_end_matches(['*', '&', ' ']));
    let says: Vec<String> = types::split_top(said.split_once('<')?.1.strip_suffix('>')?, ",").into_iter().map(|t| t.trim().to_owned()).collect();
    let maps = kind.ends_with("Map");
    let hint = usize::from(name == "emplace_hint" || name == "emplace" && matches!(kind.as_str(), "CppList" | "Vec") && args.first().is_some_and(|(_, n)| {
        let first = types::map_cpp_type(n.plain_type(), ctx);
        super::keys::place(&first).is_some() || first.starts_with('*')
    }));
    let plain = |a: &(String, N<'a>), ctx: &Ctx<'a>| {
        let ty = types::map_cpp_type(a.1.plain_type(), ctx);
        if a.0.starts_with('"') {
            return (a.0.clone(), "&'static str".to_owned());
        }
        if a.1.category == "lvalue" && !known::is_plain(&ty) && !ty.starts_with('&') { (format!("&{}", a.0), format!("&{ty}")) } else { (a.0.clone(), ty) }
    };
    let skip = hint + usize::from(maps);
    let (elem, says) = if maps { (held.get(1)?, says.get(1)?) } else { (held.first()?, says.first()?) };
    let rest = args.get(skip..)?;
    if rest.is_empty() || maps && args.len() < skip || matches!(rest, [one] if types::map_cpp_type(one.1.plain_type(), ctx) == *elem) || known::is_plain(elem) {
        return None;
    }
    let nodes: Vec<N<'a>> = rest.iter().map(|a| a.1).collect();
    let made = made_object(says, elem, &nodes, ctx).ok()?;
    let mut all: Vec<(String, String)> = args[..skip].iter().map(|a| plain(a, ctx)).collect();
    all.push((made, elem.clone()));
    Some(all)
}

/// One of the things in `streams.rs`, made from `given`.
fn library_object<'a>(ty: &str, said: &str, given: &[N<'a>], ctx: &mut Ctx<'a>) -> Result<String, String> {
    let args: Vec<N<'a>> = given.iter().filter(|a| a.kind != "CXXDefaultArgExpr").copied().collect();
    let mut given = Vec::new();
    for a in &args {
        given.push((expr::draft_expr(a, ctx)?, types::map_cpp_type(&types::strip_cv(a.plain_type().trim_end_matches(['&', ' '])), ctx)));
    }
    if let ([source], [(value, is)]) = (args.as_slice(), given.as_slice()) {
        if is == ty {
            return Ok(taken(value, *source));
        }
        if let Some(gives) = ty.split_once("CppTask<").and_then(|(_, t)| t.strip_suffix('>')) {
            let held = format!("{}(){}>>", types::FUNCTION, if gives == "()" { String::new() } else { format!(" -> {gives}") });
            return Ok(format!("{}::new({})", ty.replacen('<', "::<", 1), function(&held, *source, value, ctx)));
        }
    }
    super::streams::made(ty, said, &given).ok_or_else(|| format!("{ty} made from {} parts", given.len()))
}

pub fn draft_construct<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    // Only this object stands there, nothing that it is made from.
    let at = ctx.place.take();
    let ty = types::map_cpp_type(node.plain_type(), ctx);
    if node.inner().is_empty() && known::is_plain(&ty) && !ty.starts_with('[') {
        return Ok(types::default_value_for(&ty));
    }
    // A lambda with a name is copied, or its last use moves it.
    if node.plain_type().contains("(lambda at ") && !node.plain_type().contains('<') && let [one] = node.inner() {
        let of = expr::draft_expr(one, ctx)?;
        return Ok(if one.category == "lvalue" { format!("({of}).clone()") } else { of });
    }
    let deque = ty.starts_with("std::collections::VecDeque<");
    // `std::unique_ptr<u8[]>(new u8[n])`: a list that is as long.
    if ty.starts_with("Vec<") && types::strip_cv(node.plain_type()).starts_with("std::unique_ptr<") && let [one, ..] = node.inner() && let of = expr::bare(one) && of.kind == "CXXNewExpr"
        && let table = draft_new(of, ctx)? && let Some(all) = table.strip_prefix("Box::into_raw(").and_then(|t| t.rsplit_once(").cast::<")) {
        return Ok(format!("Vec::from({})", all.0));
    }
    if super::variants::is(&ty) {
        return match node.inner() {
            [] => Ok(format!("<{ty}>::default()")),
            [one, rest @ ..] if rest.iter().all(|a| a.kind == "CXXDefaultArgExpr") => super::variants::made(&ty, *one, ctx),
            _ => Err("std::variant made in its place".into()),
        };
    }
    if let Some(kind) = super::keys::own_name(&ty).filter(|k| matches!(*k, "CppLock" | "CppThread" | "CppTime" | "CppWhen" | "CppMutex" | "CppSignal" | "CppStop" | "CppStopCall" | "CppCount" | "CppRef" | "CppDate" | "CppAtomic")) {
        return waits(kind, &ty, node.plain_type(), node.inner(), ctx);
    }
    if matches!(super::keys::own_name(&ty), Some("CppSpan" | "CppSpans" | "CppSpanMap" | "CppBack" | "CppRange" | "CppBits" | "CppBit")) {
        let args: Vec<N<'a>> = node.inner().iter().filter(|a| a.kind != "CXXDefaultArgExpr").copied().collect();
        if let [source] = args.as_slice() && types::map_cpp_type(source.plain_type(), ctx) == ty {
            return Ok(taken(&expr::draft_expr(source, ctx)?, *source));
        }
        let mut given = Vec::new();
        for a in &args {
            given.push((expr::draft_expr(a, ctx)?, types::map_cpp_type(&types::strip_cv(a.plain_type()), ctx)));
        }
        return super::ranges::made(&ty, &given).ok_or_else(|| format!("{ty} made from {} parts", given.len()));
    }
    if matches!(super::keys::own_name(&ty), Some("CppDigest" | "CppHmac" | "CppCmac" | "CppCipher" | "CppSecret")) {
        let args: Vec<N<'a>> = node.inner().iter().filter(|a| a.kind != "CXXDefaultArgExpr").copied().collect();
        if let [source] = args.as_slice() && types::map_cpp_type(source.plain_type(), ctx) == ty {
            return Ok(taken(&expr::draft_expr(source, ctx)?, *source));
        }
        let given = args.iter().map(|a| expr::draft_expr(a, ctx)).collect::<Result<Vec<_>, _>>()?;
        return super::keys::cipher_made(&ty, &given).ok_or_else(|| format!("{ty} made from {} parts", given.len()));
    }
    if super::crypto::is(&ty) {
        let args: Vec<N<'a>> = node.inner().iter().filter(|a| a.kind != "CXXDefaultArgExpr").map(|a| whole(*a, ctx)).collect();
        let mut given = Vec::new();
        for a in &args {
            given.push((expr::draft_expr(a, ctx)?, types::map_cpp_type(&types::strip_cv(a.plain_type().trim_end_matches(['&', ' '])), ctx)));
        }
        if let ([source], [(value, of)]) = (args.as_slice(), given.as_slice()) && *of == ty && !matches!(super::keys::own_name(&ty), Some("CppPipe")) {
            return Ok(taken(value, *source));
        }
        let said = types::strip_cv(node.plain_type());
        return super::crypto::made(&said, &ty, &given).ok_or_else(|| format!("{said} made from {:?}", given.iter().map(|g| &g.1).collect::<Vec<_>>()));
    }
    if super::streams::is(&ty) {
        return library_object(&ty, node.plain_type(), node.inner(), ctx);
    }
    if super::keys::kind(&ty).is_some() || ty == ctx.own("CppArgs") {
        let args: Vec<N<'a>> = node.inner().iter().filter(|a| a.kind != "CXXDefaultArgExpr").copied().collect();
        match args.as_slice() {
            [] => return Ok(format!("<{ty}>::default()")),
            [source] if types::map_cpp_type(source.plain_type(), ctx) == ty => return Ok(taken(&expr::draft_expr(source, ctx)?, *source)),
            [list] if list.kind == "CXXStdInitializerListExpr" => return Ok(format!("<{ty}>::from({})", expr::listed(list, ctx)?)),
            [list] if types::strip_cv(list.plain_type()).starts_with("std::initializer_list<") => return Ok(format!("{}.into_iter().collect::<{ty}>()", taken(&expr::draft_expr(list, ctx)?, *list))),
            [first, last] if types::map_cpp_type(first.plain_type(), ctx) == types::map_cpp_type(last.plain_type(), ctx) && super::keys::walks(&types::map_cpp_type(first.plain_type(), ctx)) => {
                return Ok(format!("{}({}, {}).collect::<{ty}>()", ctx.own("cpp_between"), expr::draft_expr(first, ctx)?, expr::draft_expr(last, ctx)?));
            }
            _ => {}
        }
    }
    if let Some(done) = super::wide::made(&node.plain_type(), node.inner(), ctx) {
        return done;
    }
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
                return Ok(taken(&value, source));
            }
            [list] if list.kind == "CXXStdInitializerListExpr" => {
                return Ok(format!("<{ty}>::from({})", expr::listed(list, ctx)?));
            }
            [count] if matches!(types::map_cpp_type(count.plain_type(), ctx).as_str(),
                "u32" | "u64" | "usize" | "i32" | "i64") => {
                let n = expr::draft_expr(count, ctx)?;
                return Ok(format!("vec![Default::default(); ({n}) as usize]{}", if deque { ".into()" } else { "" }));
            }
            [count, value] if matches!(types::map_cpp_type(count.plain_type(), ctx).as_str(), "u8" | "u16" | "u32" | "u64" | "i8" | "i16" | "i32" | "i64") => {
                let (n, v) = (expr::draft_expr(count, ctx)?, expr::draft_expr(value, ctx)?);
                return Ok(format!("vec![({v}).clone(); ({n}) as usize]{}", if deque { ".into()" } else { "" }));
            }
            [first, last] => {
                if let (Some(a), Some(b)) = (range_receiver(first, "begin"), range_receiver(last, "end"))
                    && a.refers().is_some_and(|r| !r.id.is_empty() && b.refers().is_some_and(|s| s.id == r.id))
                {
                    let all = expr::draft_expr(a, ctx)?;
                    let of = types::map_cpp_type(&types::strip_cv(a.plain_type().trim_end_matches(['&', ' '])), ctx);
                    if types::is_span(&of) {
                        return Ok(format!("(*{all}).to_vec(){}", if deque { ".into()" } else { "" }));
                    }
                    if super::keys::kind(&of).is_some() {
                        return Ok(format!("{all}.each().cloned().collect::<{ty}>()"));
                    }
                    // The letters of a text.
                    if matches!(of.as_str(), "String" | "&'static str") {
                        let elem = ty.split_once('<').map_or("_", |t| t.1.trim_end_matches('>'));
                        return Ok(format!("{all}.as_bytes().iter().map(|b| *b as {elem}).collect::<{ty}>()"));
                    }
                    if types::map_cpp_type(&types::strip_cv(a.plain_type().trim_end_matches(['&', ' '])), ctx).starts_with("std::collections::VecDeque<") {
                        return Ok(format!("{all}.iter().cloned().collect::<{ty}>()"));
                    }
                    return Ok(format!("{all}.to_vec(){}", if deque { ".into()" } else { "" }));
                }
                let from = types::map_cpp_type(first.plain_type(), ctx);
                if super::keys::place(&from).is_some() {
                    return Ok(format!("{}({}, {}).collect::<{ty}>()", ctx.own("cpp_between"), expr::draft_expr(first, ctx)?, expr::draft_expr(last, ctx)?));
                }
                if from.starts_with('*') && !types::is_span(&from) {
                    let (a, b) = (expr::draft_expr(first, ctx)?, expr::draft_expr(last, ctx)?);
                    return Ok(format!("{{ let (__a, __b) = (({a}).cast_const(), ({b}).cast_const()); (0..unsafe {{ __b.offset_from(__a) }}).map(|__i| unsafe {{ (*__a.offset(__i)).clone() as _ }}).collect::<{ty}>() }}").replace(").cast_const()", if from.starts_with("*mut") { ").cast_const()" } else { ")" }));
                }
            }
            _ => {}
        }
    }
    if types::is_span(&ty) {
        return span(&ty, node.inner(), ctx);
    }
    if let Some(of) = of_option(node, ctx) && let [one] = node.inner() {
        let value = expr::draft_expr(one, ctx)?;
        let from = types::map_cpp_type(&types::strip_cv(one.plain_type().trim_end_matches(['&', ' '])), ctx);
        return Ok(if from == ty { taken(&value, *one) } else if value == "None" || from.ends_with("nullopt_t") { "None".into() } else if known::is_plain(&of) { format!("Some(({value}) as {of})") } else if from == of { format!("Some({})", taken(&value, *one)) } else if let (Some(has), Some(to)) = (types::parts(&from), types::parts(&of)) && has.len() == to.len() {
            let all: Vec<String> = has.iter().zip(&to).enumerate().map(|(i, (f, t))| part(format!("__p.{i}"), f, t, ctx)).collect();
            format!("{{ let __p = {}; Some({}) }}", taken(&value, *one), types::tuple(&all))
        } else {
            let said = types::strip_cv(node.plain_type());
            let said = said.strip_prefix("std::optional<").and_then(|t| t.strip_suffix('>')).unwrap_or_default().to_owned();
            format!("Some({})", made_object(&said, &of, &[*one], ctx)?)
        });
    }
    if ty.starts_with(types::FUNCTION) {
        return match node.inner() {
            [] => Ok("None".into()),
            [of, ..] => expr::draft_expr(of, ctx).map(|v| function(&ty, *of, &v, ctx)),
        };
    }
    let given = match node.inner() {
        [given @ .., last] if last.kind == "CXXDefaultArgExpr" && last.plain_type().contains("std::allocator<") => given,
        given => given,
    };
    if types::smart(&ty).is_some() {
        return match given {
            [] => Ok("Default::default()".into()),
            [of, ..] if given[1..].iter().all(|g| g.kind == "CXXDefaultArgExpr") => pointer(&ty, node.plain_type(), *of, ctx),
            [of, at] if types::smart(&types::map_cpp_type(of.plain_type(), ctx)).is_some() => Ok(format!("{}.to({})", expr::draft_expr(of, ctx)?, expr::draft_expr(at, ctx)?)),
            _ => Err("pointer with its own way to delete".into()),
        };
    }
    if let Some(parts) = types::parts(&ty) && !given.is_empty() {
        return tuple(&parts, &ty, given, ctx);
    }
    if let [one] = given && node.plain_type().contains("std::") && types::map_cpp_type(&types::strip_cv(one.plain_type()), ctx) == ty {
        let value = expr::draft_expr(one, ctx)?;
        return Ok(if known::is_plain(&ty) { value } else { taken(&value, one) });
    }
    if let [one] = given && known::is_plain(&ty) && !ty.starts_with(['*', '[']) && known::is_plain(&types::map_cpp_type(&types::strip_cv(one.plain_type()), ctx)) {
        let value = expr::draft_expr(one, ctx)?;
        return Ok(if ty == "bool" { value } else { format!("(({value}) as {ty})") });
    }
    let found = known::constructors(node, ctx);
    let args = known::construct_arguments(ctx.known.records(node.plain_type()).first().copied(), given, &found, ctx)?;
    // What walks through a table is a pointer here.
    if ty.starts_with("*const ") || ty.starts_with("*mut ") {
        return match args.as_slice() {
            [] => Ok(types::default_value_for(&ty)),
            [at] => Ok(format!("(({at}) as {ty})")),
            _ => Err(format!("{ty} from several things")),
        };
    }
    if ty.starts_with(super::library::MODULE) && !args.is_empty() {
        return match given {
            [one] if types::map_cpp_type(one.plain_type(), ctx) == ty => Ok(taken(&args[0], one)),
            _ => Ok(super::library::construct(&ty, given, &args, ctx)),
        };
    }
    let library = types::strip_cv(node.plain_type()).trim_start_matches("::").starts_with("std::");
    if !library && let [(_, ctor), ..] = found.as_slice() && (ctor.is_implicit || ctor.is_defaulted) && !known::taken_over(ctor) && let [arg] = args.as_slice() {
        // Only copying and moving take something and are made by the compiler.
        return Ok(taken(arg, given[0]));
    }
    let mut places: Vec<_> = found.iter().filter(|(_, c)| !c.is_defaulted || !args.is_empty()).filter_map(|(new, _)| new.clone()).collect();
    places.dedup();
    let new = match places.as_slice() {
        [new] if !library => new.clone(),
        _ => "new".to_owned(),
    };
    if library && let [arg] = args.as_slice() && types::map_cpp_type(given[0].plain_type(), ctx) == ty {
        return Ok(taken(arg, given[0]));
    }
    if let [arg] = args.as_slice() {
        // From a text that stands there, not from a pointer to one.
        if matches!(ty.as_str(), "&'static str" | "String") && let [one] = given && expr::bare(one).kind == "StringLiteral" {
            let text = any_text(&expr::draft_expr(expr::bare(one), ctx)?);
            return Ok(if ty == "String" { format!("String::from({text})") } else { text });
        }
        // A text of the program that is kept as a pointer, up to its zero.
        if matches!(ty.as_str(), "&'static str" | "String") && let [one] = given && types::map_cpp_type(one.plain_type(), ctx).ends_with(" i8") {
            let text = letters_at(arg);
            return Ok(if ty == "String" { format!("{text}.to_owned()") } else { text });
        }
        if ty == "&'static str" || ty.starts_with('[') {
            return Ok(arg.clone());
        }
        if ty == "String" && (arg.starts_with('[') || given.first().is_some_and(|g| types::map_cpp_type(g.plain_type(), ctx) == "Vec<i8>")) {
            return Ok(format!("unsafe {{ String::from_utf8_unchecked({arg}.iter().map(|b| *b as u8).collect()) }}"));
        }
        if ty == "String" {
            return Ok(format!("String::from({arg})"));
        }
    }
    // Letters from a pointer, or the same letter many times.
    if let ([a, b], "String" | "&'static str") = (args.as_slice(), ty.as_str()) && given.len() == 2 {
        let kind = |i: usize| types::map_cpp_type(&types::strip_cv(given[i].plain_type()), ctx);
        let count = |t: &str| matches!(t, "u8" | "u16" | "u32" | "u64" | "i32" | "i64");
        match (kind(0).as_str(), kind(1).as_str()) {
            ("*const i8" | "*mut i8", n) if count(n) => {
                let bytes = format!("unsafe {{ std::slice::from_raw_parts(({a}) as *const u8, ({b}) as usize) }}");
                return Ok(if ty == "String" { format!("unsafe {{ String::from_utf8_unchecked({bytes}.to_vec()) }}") } else { format!("unsafe {{ std::str::from_utf8_unchecked({bytes}) }}") });
            }
            (n, "i8") if count(n) && ty == "String" => return Ok(format!("unsafe {{ String::from_utf8_unchecked(vec![({b}) as u8; ({a}) as usize]) }}")),
            _ => {}
        }
    }
    if ctx.known.places.project && !args.is_empty() && (ty == "String" || ty == "&'static str" || ty.starts_with("Vec<")) {
        return Ok(super::library::construct(&ty, given, &args, ctx));
    }
    if args.is_empty() && (library || places.is_empty() || ty.starts_with(super::library::MODULE)) {
        Ok(at.map_or_else(|| types::default_value_for(&ty), |at| default_at(&ty, Some(&node.plain_type()), &at, ctx)))
    } else if ty.contains('<') || ty.starts_with(['[', '&', '*', '(']) {
        Ok(call_new(&format!("<{ty}>::{new}"), args, at, ctx))
    } else {
        Ok(call_new(&format!("{ty}::{new}"), args, at, ctx))
    }
}

/// `std::pair` and `std::tuple`, from the parts or from another one.
fn tuple<'a>(parts: &[&str], ty: &str, given: &[N<'a>], ctx: &mut Ctx<'a>) -> Result<String, String> {
    if let [of] = given {
        let from = types::map_cpp_type(of.plain_type(), ctx);
        if from == ty || types::parts(&from).is_some_and(|f| f.len() == parts.len() && parts.len() > 1) {
            let value = expr::draft_expr(of, ctx)?;
            if from == ty {
                return Ok(taken(&value, of));
            }
            // What says that there is nothing needs no value to be made from.
            let empty: Vec<bool> = types::parts(&from).unwrap_or_default().iter().zip(parts).map(|(f, to)| f.ends_with("nullopt_t") && to.starts_with("Option<")).collect();
            let mut inner = expr::bare(of);
            while matches!(inner.kind, "CXXConstructExpr" | "CXXFunctionalCastExpr" | "MaterializeTemporaryExpr" | "CXXBindTemporaryExpr" | "ExprWithCleanups" | "ImplicitCastExpr") && inner.inner().len() == 1 { inner = inner.inner()[0] }
            if empty.contains(&true) && inner.inner().iter().filter(|a| a.kind != "CXXDefaultArgExpr").count() >= parts.len() {
                let all: Vec<N<'a>> = inner.inner().iter().rev().take(parts.len()).rev().copied().collect();
                let froms: Vec<String> = types::parts(&from).unwrap_or_default().iter().map(|t| (*t).to_owned()).collect();
                let mut made = Vec::new();
                for (i, a) in all.iter().enumerate() {
                    made.push(if empty[i] { "None".to_owned() } else { let v = expr::draft_expr(a, ctx)?; part(taken(&v, a), &froms[i], parts[i], ctx) });
                }
                return Ok(types::tuple(&made));
            }
            let made: Vec<_> = types::parts(&from).unwrap_or_default().iter().zip(parts).enumerate().map(|(i, (f, to))| part(format!("__p.{i}"), f, to, ctx)).collect();
            let typed = if from.contains("*mut ()") { format!(": {from}") } else { String::new() }; // of a bare null
            return Ok(format!("{{ let __p{typed} = {}; {} }}", taken(&value, of), types::tuple(&made)));
        }
    }
    if given.len() != parts.len() {
        return Err("std::pair or std::tuple made in pieces".into());
    }
    let mut made = Vec::new();
    for (n, to) in given.iter().zip(parts) {
        let from = types::map_cpp_type(n.plain_type(), ctx);
        let value = expr::draft_expr(n, ctx)?;
        if expr::bare(n).kind == "StringLiteral" && to.starts_with("*const ") {
            made.push(expr::c_string(&value, to));
            continue;
        }
        if *to == "String" && from != *to && let Some(from) = text(*n, &value, ctx) {
            made.push(format!("({from}).to_string()"));
            continue;
        }
        if n.category == "lvalue" && to.starts_with('*') && n.plain_type().ends_with(']') && !types::is_span(to) {
            made.push(format!("(({value}).as_ptr().cast_mut() as {to})")); // a table is where it begins
            continue;
        }
        if n.category == "lvalue" && to.strip_prefix("*mut ").or_else(|| to.strip_prefix("*const ")) == Some(from.as_str()) {
            made.push(format!("(&raw const {value}) as {to}")); // a part that is a reference
            continue;
        }
        let value = if known::is_plain(&from) || expr::is_made(n) { value } else { taken(&value, n) };
        made.push(part(value, &from, to, ctx));
    }
    Ok(types::tuple(&made))
}

/// An object of the project's class `to` from one value of another type, with the constructor that C++ takes for that.
pub fn made_from(value: &str, from: &str, to: &str, ctx: &Ctx<'_>) -> Option<String> {
    if from == to || !to.starts_with("crate::cpp::") || to.contains('<') {
        return None;
    }
    let class = ctx.known.places.path_class(to)?;
    let takes = |k: &N<'_>| {
        let mut all = k.inner().iter().filter(|p| p.kind == "ParmVarDecl");
        let first = all.next().filter(|_| all.next().is_none())?;
        Some((first.plain_type().to_owned(), types::map_cpp_type(&types::behind(first.plain_type()), ctx)))
    };
    let all: Vec<(String, (String, String))> = known::made(class.node).into_iter().filter_map(|(new, k)| Some((new, takes(&k)?))).collect();
    let number = |t: &str| known::is_plain(t) && !t.starts_with(['*', '[']) && t != "bool";
    let moved = value.starts_with("std::mem::take(") || value.starts_with("__p.");
    // As good as a template that takes anything, and then C++ takes the one that is no template.
    let plain = all.iter().find(|(new, (said, is))| is == from && types::held(said).is_none() && !new.contains("_of_"));
    let (new, (said, is)) = plain.or_else(|| all.iter().find(|(_, (said, is))| is == from && said.ends_with("&&") == moved)).or_else(|| all.iter().find(|(_, (_, is))| is == from)).or_else(|| all.iter().find(|(_, (_, is))| number(is) && number(from)))?;
    let value = if is == from { value.to_owned() } else { format!("(({value}) as {is})") };
    Some(if types::held(said).is_some() {
        format!("{{ let mut __v = {value}; {to}::{new}((&raw mut __v) as {}) }}", types::map_held(said, ctx))
    } else {
        format!("{to}::{new}({value})")
    })
}

fn part(value: String, from: &str, to: &str, ctx: &Ctx<'_>) -> String {
    if let Some(kept) = super::variants::kept(&value, from, to) {
        return kept;
    }
    if from == to {
        value
    } else if types::smart(to).is_some() && (value.starts_with("std::ptr::null") || from == "*mut _" || from == "*mut ()") {
        "Default::default()".into()
    } else if let Some(of) = to.strip_prefix("Option<").and_then(|t| t.strip_suffix('>')).filter(|_| !from.starts_with("Option<") && !to.starts_with(types::FUNCTION)) {
        if value == "None" || from.ends_with("nullopt_t") { "None".into() } else { format!("Some({})", part(value, from, of, ctx)) }
    } else if let Some(made) = made_from(&value, from, to, ctx) {
        made
    } else if known::is_plain(from) && known::is_plain(to) && !to.starts_with(['*', '[']) && to != "bool" || [from, to].iter().all(|t| t.starts_with('*') && !types::is_span(t)) {
        format!("(({value}) as {to})")
    } else {
        convert(&value, from, to)
    }
}

/// `char data[]` at the end of a class takes no room: what follows it in memory belongs to it.
fn field_type(field: N<'_>, ctx: &Ctx<'_>) -> String {
    match field.plain_type().strip_suffix("[]") {
        Some(of) => format!("[{}; 0]", types::map_held(of.trim(), ctx)),
        None => types::map_held(field.plain_type(), ctx),
    }
}

/// A text, or a letter, as something that `format!` takes.
pub fn text<'a>(node: N<'a>, value: &str, ctx: &Ctx<'a>) -> Option<String> {
    if expr::bare(node).kind == "StringLiteral" && node.kind != "CXXConstructExpr" {
        return expr::bare(node).value.and_then(|v| expr::literal(v).ok()).map(|t| any_text(&t)).filter(|t| !t.starts_with('['));
    }
    Some(match types::map_cpp_type(&types::strip_cv(node.plain_type().trim_end_matches(['&', ' '])), ctx).as_str() {
        "String" | "&'static str" => value.to_owned(),
        "i8" if node.plain_type().contains("char") => format!("unsafe {{ String::from_utf8_unchecked(vec![({value}) as u8]) }}"),
        "*const i8" | "*mut i8" => letters_at(value),
        // `const value_type *`: what the text itself calls its letters.
        at if at.starts_with('*') && at.ends_with("::value_type") => letters_at(value),
        table if table.starts_with("[i8; ") && !value.starts_with('[') => letters_at(&format!("({value}).as_ptr()")),
        _ => return None,
    })
}

/// The places in `std::tie(a, b)`.
fn tied<'a>(of: N<'a>) -> Option<&'a [N<'a>]> {
    let call = expr::bare(of);
    let (callee, given) = call.inner().split_first().filter(|_| call.kind == "CallExpr")?;
    expr::bare(callee).refers().is_some_and(|r| r.name() == "tie" && r.kind == "FunctionDecl").then_some(given)
}

/// `std::tie(a, b) = f()` and `std::tie(a, b) < std::tie(c, d)`.
fn draft_tied<'a>(op: &str, left: N<'a>, right: N<'a>, ctx: &mut Ctx<'a>) -> Option<Result<String, String>> {
    // `a < b` is `(a <=> b) < 0` for Clang.
    let compared = expr::bare(left);
    if let [way, a, b] = compared.inner() && compared.kind == "CXXOperatorCallExpr" && expr::bare(way).refers().is_some_and(|r| r.name() == "operator<=>") && tied(a).is_some() {
        return draft_tied(op, a, b, ctx);
    }
    if let [way, a, b] = compared.inner() && compared.kind == "CXXOperatorCallExpr" && expr::bare(way).refers().is_some_and(|r| r.name() == "operator<=>")
        && matches!(op, "operator<" | "operator>" | "operator<=" | "operator>=")
        && [a, b].iter().all(|n| types::map_cpp_type(&types::strip_cv(whole(**n, ctx).plain_type().trim_end_matches(['&', ' '])), ctx).starts_with('*')) {
        let (a, b) = (expr::draft_expr(whole(*a, ctx), ctx), expr::draft_expr(whole(*b, ctx), ctx));
        return Some(a.and_then(|a| b.map(|b| format!("((({a}).cast::<()>() as *const ()) {} (({b}).cast::<()>() as *const ()))", &op[8..]))));
    }
    let places = tied(left)?;
    let mut drafts = |of: &[N<'a>], before: &str| of.iter().map(|n| expr::draft_expr(n, ctx).map(|v| format!("{before}{v}"))).collect::<Result<Vec<_>, _>>();
    if let Some(sign) = match op { "operator<" => Some("<"), "operator>" => Some(">"), "operator<=" => Some("<="), "operator>=" => Some(">="), "operator==" => Some("=="), "operator!=" => Some("!="), _ => None } {
        let others = tied(right)?;
        return Some(drafts(places, "&").and_then(|a| Ok(format!("({} {sign} {})", types::tuple(&a), types::tuple(&drafts(others, "&")?)))));
    }
    if op != "operator=" {
        return None;
    }
    // All values are there before the first place changes.
    let to = match drafts(places, "") { Ok(to) => to, Err(e) => return Some(Err(e)) };
    let from = types::map_cpp_type(right.plain_type(), ctx);
    let from = types::parts(&from).filter(|f| f.len() == places.len())?;
    let value = match expr::draft_expr(right, ctx) { Ok(v) => taken(&v, right), Err(e) => return Some(Err(e)) };
    let mut out = format!("{{ let __t = {value};");
    for (i, ((n, place), from)) in places.iter().zip(&to).zip(from).enumerate() {
        if expr::bare(n).refers().is_some_and(|r| r.name() == "ignore") {
            continue;
        }
        out += &format!(" {place} = {};", part(format!("__t.{i}"), from, &types::map_cpp_type(n.plain_type(), ctx), ctx));
    }
    Some(Ok(out + " }"))
}

/// `std::get<1>(x)`. Clang only says what it gives, so there must be one part like that.
fn got<'a>(of: N<'a>, node: N<'a>, ctx: &mut Ctx<'a>) -> Option<Result<String, String>> {
    let ty = types::map_cpp_type(of.plain_type(), ctx);
    let gives = types::map_cpp_type(node.plain_type(), ctx);
    let parts = types::parts(&ty)?;
    // `typename tuple_element<1UL, tuple<…>>::type &(…)`: some libraries say it after all.
    if let Some(i) = crate::ast::walk(node).filter_map(|k| k.refers()).find(|r| r.name() == "get").and_then(|r| r.plain_type().split_once("tuple_element<")?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse::<usize>().ok()).filter(|i| *i < parts.len()) {
        return Some(expr::draft_expr(of, ctx).map(|v| format!("{v}.{i}")));
    }
    // Two parts are alike: then only the source says which one it is.
    let written = |count: usize| {
        let bytes = std::fs::read(node.begin.file).ok()?;
        let text = String::from_utf8_lossy(bytes.get(node.begin.offset..)?.get(..40).unwrap_or_default()).into_owned();
        let i: usize = text.strip_prefix("std::").unwrap_or(&text).strip_prefix("get<")?.split_once('>')?.0.trim().parse().ok()?;
        (i < count).then_some(i)
    };
    if parts.iter().filter(|p| **p == gives).count() > 1 && let Some(i) = written(parts.len()) {
        return Some(expr::draft_expr(of, ctx).map(|v| format!("{v}.{i}")));
    }
    let mut fits = parts.iter().enumerate().filter(|(_, p)| **p == gives);
    Some(match (fits.next(), fits.next()) {
        (Some((i, _)), None) => expr::draft_expr(of, ctx).map(|v| format!("{v}.{i}")),
        _ => Err("std::get of a part that is like another".into()),
    })
}

/// What C++ turns into the type of a part by itself.
fn convert(value: &str, from: &str, to: &str) -> String {
    match (from, to) {
        ("&'static str", "String") => format!("String::from({value})"),
        _ => value.to_owned(),
    }
}

/// A type of a library, which has no parts for its bases here.
pub(super) fn foreign(ty: &str) -> bool {
    ty.starts_with(super::library::MODULE) || super::keys::own_name(ty).is_some_and(|n| n.starts_with("Cpp"))
}

/// What an iterator shows, where the library only has a name of its own for that: `*it` and `it->`.
fn shown<'a>(node: N<'a>, ctx: &Ctx<'a>) -> Option<String> {
    let call = expr::bare(node);
    let [callee, it] = call.inner() else { return None };
    if call.kind != "CXXOperatorCallExpr" || !expr::bare(callee).refers().is_some_and(|r| matches!(r.name(), "operator*" | "operator->")) {
        return None;
    }
    let ty = types::map_cpp_type(&types::strip_cv(it.plain_type().trim_end_matches(['&', ' '])), ctx);
    // An iterator that is only a pointer here says what is there where the call itself does not.
    let plain = || expr::pointee(&ty).map(|p| p.0).filter(|p| *p != "_" && types::map_cpp_type(&types::strip_cv(call.plain_type().trim_end_matches(['&', '*', ' '])), ctx) == "_");
    super::keys::place(&ty).or_else(plain).map(str::to_owned)
}

/// The type of ours that an object of a class of the project begins with, where `node` is another part of that.
fn made_of<'a>(node: N<'a>, ctx: &Ctx<'a>) -> Option<String> {
    let mut object = node;
    while matches!(object.kind, "ImplicitCastExpr" | "ParenExpr") && let [inner] = object.inner() {
        object = *inner;
    }
    let mut class = *ctx.known.records(&types::strip_cv(object.plain_type().trim_end_matches(['*', '&', ' ']))).first()?;
    loop {
        let base = class.bases().first()?.plain_type();
        let of = types::map_cpp_type(base, ctx);
        if super::keys::own_name(&of).is_some_and(|n| n.starts_with("Cpp")) {
            return Some(of);
        }
        class = ctx.known.base(class, base)?;
    }
}

/// The object of the library of which `node` is only a part.
fn whole<'a>(node: N<'a>, ctx: &Ctx<'a>) -> N<'a> {
    let mut at = node;
    while matches!(at.kind, "ImplicitCastExpr" | "ParenExpr") && let [inner] = at.inner()
        && (at.kind == "ParenExpr" || at.cast.ends_with("DerivedToBase")) && (types::strip_cv(inner.plain_type()).starts_with("std::")
            || foreign(&types::map_cpp_type(&types::strip_cv(known::said(*inner).trim_end_matches(['*', '&', ' '])), ctx))) {
        at = *inner;
    }
    at
}

/// The `operator()` of a class of the project that takes `gets`: its name in Rust, what it takes and what it gives.
fn calls<'a>(node: N<'a>, path: &str, gets: &[String], ctx: &Ctx<'a>) -> Option<(String, Vec<String>, String)> {
    let class = ctx.known.places.path_class(path).map(|c| c.node).or_else(|| ctx.known.records(&types::strip_cv(node.plain_type().trim_end_matches(['&', ' ']))).first().copied())?;
    let all: Vec<_> = class.inner().iter().flat_map(|m| if m.kind == "FunctionTemplateDecl" { m.inner().iter().copied().filter(|v| super::templates::is_version(v)).collect() } else { vec![*m] })
        .filter(|m| m.kind == "CXXMethodDecl" && m.name() == "operator()").filter_map(|m| {
            let (gives, takes) = crate::compare_cpp::split_fn_signature(m.plain_type())?;
            Some((method_name(m.id, "operator()", ctx), takes.iter().map(|t| types::map_held(t, ctx)).collect::<Vec<_>>(), types::map_held(&gives, ctx)))
        }).filter(|m| m.1.len() == gets.len()).collect();
    all.iter().find(|m| m.1 == gets).or(all.first().filter(|_| all.len() == 1)).cloned()
}

/// A `std::function` that holds `value`.
fn function<'a>(ty: &str, node: N<'a>, value: &str, ctx: &Ctx<'a>) -> String {
    let from = types::map_cpp_type(&types::strip_cv(node.plain_type().trim_end_matches(['&', ' '])), ctx);
    let held = ty.strip_prefix("Option<").and_then(|t| t.strip_suffix('>')).unwrap_or(ty);
    // What a call gets and gives.
    let says = |t: &str| {
        let t = t.strip_prefix(types::FUNCTION)?.strip_prefix('(')?.strip_suffix(">>")?;
        let (mut depth, mut end) = (1, 0);
        for (i, c) in t.char_indices() {
            match c { '(' => depth += 1, ')' => depth -= 1, _ => {} }
            if depth == 0 { end = i; break }
        }
        let params: Vec<String> = types::split_top(&t[..end], ",").into_iter().map(|p| p.trim().to_owned()).filter(|p| !p.is_empty()).collect();
        Some((params, t[end + 1..].trim_start_matches(" -> ").to_owned()))
    };
    if from == ty {
        taken(value, node)
    } else if value.starts_with("std::ptr::null") || value == "None" {
        "None".into()
    } else if types::is_call(&from) && !types::function_type(node.plain_type()) {
        format!("{value}.map(|f| std::sync::Arc::new(f) as {held})")
    } else if from.starts_with(types::FUNCTION) {
        // One that takes or gives something a little different.
        let (Some((has, gives)), Some((gets, wanted))) = (says(&from), says(ty)) else { return format!("Some(std::sync::Arc::new({value}) as {held})") };
        let names: Vec<String> = (0..gets.len()).map(|i| format!("p{i}")).collect();
        let given: Vec<String> = names.iter().zip(gets.iter().zip(&has)).map(|(n, (from, to))| part(n.clone(), from, to, ctx)).collect();
        let call = format!("(f.as_ref().unwrap())({})", given.join(", "));
        let call = if wanted.is_empty() { format!("{{ {call}; }}") } else { part(call, &gives, &wanted, ctx) };
        format!("{{ let f = {}; Some(std::sync::Arc::new(move |{}| {call}) as {held}) }}", taken(value, node), names.iter().zip(&gets).map(|(n, t)| format!("{n}: {t}")).collect::<Vec<_>>().join(", "))
    } else if let Some((gets, wanted)) = says(ty) && !from.starts_with(super::library::MODULE)
        && let Some((name, has, gives)) = calls(node, &from, &gets, ctx) {
        // An object of a class with an `operator()`. That one may change the object.
        let given: Vec<String> = gets.iter().zip(&has).enumerate().map(|(i, (from, to))| part(format!("p{i}"), from, to, ctx)).collect();
        let call = format!("(*(&raw const f).cast_mut()).{name}({})", given.join(", "));
        let call = if wanted.is_empty() { format!("{{ {call}; }}") } else { part(call, &gives, &wanted, ctx) };
        let names: Vec<String> = gets.iter().enumerate().map(|(i, t)| format!("p{i}: {t}")).collect();
        format!("{{ let f = {}; Some(std::sync::Arc::new(move |{}| unsafe {{ {call} }}) as {held}) }}", taken(value, node), names.join(", "))
    } else if from.starts_with(super::library::MODULE) && !node.plain_type().contains("std::_Bind") {
        // An object of a library that can be called.
        super::library::construct(ty, &[node], &[value.to_owned()], ctx)
    } else {
        format!("Some(std::sync::Arc::new({value}) as {held})")
    }
}

/// `std::span` from another one, from a list, or from a place and a length or an end.
fn span<'a>(ty: &str, given: &[N<'a>], ctx: &mut Ctx<'a>) -> Result<String, String> {
    let (raw, made) = if ty.starts_with("*mut") { ("mut", "slice_from_raw_parts_mut") } else { ("const", "slice_from_raw_parts") };
    match given {
        [] => Ok(types::default_value_for(ty)),
        [of] => {
            let from = types::map_cpp_type(of.plain_type(), ctx);
            let value = expr::draft_expr(of, ctx)?;
            if from == ty {
                Ok(value)
            } else if types::is_span(&from) {
                Ok(format!("({value} as {ty})"))
            } else if from.starts_with("Vec<") || from.starts_with('[') {
                // One that is made here lives until the statement is over.
                Ok(if expr::is_made(of) { format!("(&{}{value}[..] as {ty})", if raw == "mut" { "mut " } else { "" }) } else { format!("(&raw {raw} {value}[..])") })
            } else {
                Err("span of something that is no list".into())
            }
        }
        [from, to] => {
            let (a, b) = (expr::draft_expr(from, ctx)?, expr::draft_expr(to, ctx)?);
            Ok(if types::map_cpp_type(to.plain_type(), ctx).starts_with('*') {
                format!("{{ let __a = {a}; std::ptr::{made}(__a, ({b}).offset_from(__a) as usize) }}")
            } else {
                format!("std::ptr::{made}({a}, ({b}) as usize)")
            })
        }
        _ => Err("span of three things".into()),
    }
}

/// What a `std::optional` holds.
fn of_option<'a>(node: N<'a>, ctx: &Ctx<'a>) -> Option<String> {
    if !types::strip_cv(node.plain_type()).starts_with("std::optional<") {
        return None;
    }
    let ty = types::map_cpp_type(node.plain_type(), ctx);
    Some(ty.strip_prefix("Option<")?.strip_suffix('>')?.to_owned())
}

/// A text that stands there, also when it is no UTF-8.
fn any_text(said: &str) -> String {
    if said.starts_with("b\"") { format!("unsafe {{ std::str::from_utf8_unchecked({said}) }}") } else { said.to_owned() }
}

/// The text at a pointer, up to its zero. A text of C++ can hold any byte, so nothing looks if it is UTF-8.
fn letters_at(at: &str) -> String {
    format!("unsafe {{ std::str::from_utf8_unchecked(std::ffi::CStr::from_ptr({at}).to_bytes()) }}")
}

/// A new object from another one: a copy, or what `std::move` leaves behind is empty.
pub fn taken(value: &str, from: N<'_>) -> String {
    if expr::is_made(from) {
        value.to_owned()
    } else if expr::is_moved(from) {
        // Moving from something `const` copies it.
        if types::is_const_qualified(from.plain_type()) { format!("({value}).clone()") } else { format!("std::mem::take(&mut {value})") }
    } else if value.starts_with("std::ptr::null") || value == "None" {
        value.to_owned()
    } else {
        format!("({value}).clone()")
    }
}

/// `std::bind(f, a, _1)`: a closure that has the first ones already.
fn bound<'a>(given: &[N<'a>], ctx: &mut Ctx<'a>) -> Result<String, String> {
    let (run, rest) = given.split_first().ok_or("std::bind of nothing")?;
    let kind = types::map_cpp_type(&types::strip_cv(run.plain_type().trim_end_matches(['&', ' '])), ctx);
    let takes: Vec<String> = kind.split_once("Fn(").or_else(|| kind.split_once("fn(")).map_or(vec![], |(_, t)| {
        let mut depth = 1;
        let end = t.find(|c| { match c { '(' => depth += 1, ')' => depth -= 1, _ => {} } depth == 0 }).unwrap_or(t.len());
        types::split_top(&t[..end], ",").into_iter().map(|p| p.trim().to_owned()).collect()
    });
    let mut lines = vec![format!("let __run = {};", taken(&expr::draft_expr(run, ctx)?, run))];
    let (mut args, mut open) = (Vec::new(), std::collections::BTreeMap::new());
    for (i, a) in rest.iter().enumerate() {
        let name = expr::bare(a).refers().map_or("", |r| r.name());
        if let Some(n) = name.strip_prefix('_').and_then(|n| n.parse::<usize>().ok()) {
            open.insert(n, takes.get(i).cloned().unwrap_or_else(|| "_".into()));
            args.push(format!("__p{n}"));
            continue;
        }
        let value = expr::draft_expr(a, ctx)?;
        lines.push(format!("let __a{i} = {};", if known::is_plain(&types::map_cpp_type(a.plain_type(), ctx)) { value } else { taken(&value, a) }));
        args.push(match takes.get(i) {
            Some(t) if i == 0 && run.plain_type().contains("::*") && !t.starts_with('*') => format!("&mut *__a{i}"),
            // `std::ref(x)` stands for `x` itself.
            Some(t) if types::map_cpp_type(a.plain_type(), ctx).contains("CppRef<") => if t.starts_with('*') { format!("__a{i}.0 as {t}") } else { format!("(*__a{i}.0).clone()") },
            Some(t) if t.starts_with('*') && !types::map_cpp_type(a.plain_type(), ctx).starts_with('*') => format!("&raw const __a{i} as {t}"),
            _ if known::is_plain(&types::map_cpp_type(a.plain_type(), ctx)) => format!("__a{i}"),
            _ => format!("__a{i}.clone()"),
        });
    }
    let last = open.keys().max().copied().unwrap_or(0);
    let params: Vec<String> = (1..=last).map(|n| format!("__p{n}: {}", open.get(&n).map_or("_", String::as_str))).collect();
    // `less` is the function itself, `&less` a pointer to it.
    let call = if types::function_type(run.plain_type()) { "(__run)" } else if kind.starts_with(types::FUNCTION) { "(__run.as_ref().unwrap())" } else if kind.starts_with("Option<") { "(__run.unwrap())" } else { "(__run)" };
    Ok(format!("{{ {} move |{}| {{ #[allow(unused_unsafe)] unsafe {{ {call}({}) }} }} }}", lines.join(" "), params.join(", "), args.join(", ")))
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

/// `std::make_unique<T>(...)` and `std::make_shared<T>(...)`: Clang does not say which constructor
/// they reach, so it is the one that takes these arguments.
pub fn draft_made<'a>(callee: N<'a>, given: &[N<'a>], node: N<'a>, ctx: &mut Ctx<'a>) -> Option<Result<String, String>> {
    if ctx.known.places.project && callee.refers().is_some_and(|r| r.name() == "bind" && ctx.known.places.value(r.id).is_none()) && node.plain_type().contains("std::_") {
        return Some(bound(given, ctx));
    }
    if let Some(done) = super::archive::call(callee, given, node, ctx).or_else(|| super::variants::draft(callee, given, node, ctx)) {
        return Some(done);
    }
    if callee.refers().is_some_and(|r| matches!(r.name(), "make_pair" | "make_tuple")) {
        let ty = types::map_cpp_type(node.plain_type(), ctx);
        return types::parts(&ty).map(|parts| tuple(&parts, &ty, given, ctx));
    }
    if let [of] = given && callee.refers().is_some_and(|r| r.kind == "FunctionDecl" && r.name() == "get" && !ctx.known.places.own.contains(r.id)) && let Some(got) = got(of, node, ctx) {
        return Some(got);
    }
    let target = callee.refers().filter(|r| r.kind == "FunctionDecl")?;
    if target.name() == "make_optional" && let [of] = given && let Some(ty) = of_option(node, ctx) {
        return Some(expr::draft_expr(of, ctx).map(|v| if known::is_plain(&ty) && !ty.starts_with('[') { format!("Some(({v}) as {ty})") } else { format!("Some({})", taken(&v, of)) }));
    }
    if let [of] = given && !ctx.known.places.own.contains(target.id) {
        match target.name() {
            "static_pointer_cast" | "const_pointer_cast" | "reinterpret_pointer_cast" => return Some(pointer(&types::map_cpp_type(node.plain_type(), ctx), node.plain_type(), of, ctx)),
            "dynamic_pointer_cast" => {
                let inner = |t: &str| types::strip_cv(t.trim_end_matches(['&', ' '])).split_once('<').and_then(|(_, of)| of.strip_suffix('>').map(types::strip_cv)).unwrap_or_default();
                let Some(class) = dispatch::real(&inner(of.plain_type()), ctx) else { return Some(Err("dynamic_pointer_cast from a class without a table".into())) };
                let to = types::map_cpp_type(&inner(node.plain_type()), ctx);
                return Some(expr::draft_expr(of, ctx).map(|v| format!("{{ let __s = &({v}); let __p = unsafe {{ {class}::cpp_part::<{to}>(__s.get()) }}; if __p.is_null() {{ Default::default() }} else {{ __s.to(__p) }} }}")));
            }
            _ => {}
        }
    }
    let holder = match target.name() { "make_unique" => "CppUnique", "make_shared" => "CppShared", _ => return None };
    let of = types::strip_cv(node.plain_type());
    let of = of.split_once('<')?.1.strip_suffix('>')?;
    let of = types::split_top(of, ",").first()?.trim().to_owned();
    if let Some(of) = of.strip_suffix("[]") && let [n] = given && holder == "CppUnique" {
        let value = types::default_value_for(&types::map_cpp_type(of, ctx));
        return Some(expr::draft_expr(n, ctx).map(|n| format!("(0..{n}).map(|_| {value}).collect::<Vec<_>>()")));
    }
    if of.ends_with(']') {
        return None;
    }
    let ty = types::map_cpp_type(&of, ctx);
    let known = if holder == "CppShared" && knows_itself(&of, ctx) { ".known()" } else { "" };
    if known::placed(&of, ctx) {
        ctx.place = Some("__at".into());
        let made = made_object(&of, &ty, given, ctx);
        ctx.place = None;
        return Some(made.map(|v| format!("{}::<{ty}>::placed(|__at| {v}){known}", ctx.own(holder))));
    }
    Some(made_object(&of, &ty, given, ctx).map(|v| format!("{}::make({v}){known}", ctx.own(holder))))
}

/// True for a class with `shared_from_this`.
pub fn knows_itself(class: &str, ctx: &Ctx<'_>) -> bool {
    ctx.known.records(class).first().is_some_and(|c| c.bases().iter().any(|b| {
        let base = types::strip_cv(b.plain_type());
        base.starts_with("std::enable_shared_from_this<") || (base != class && knows_itself(&base, ctx))
    }))
}

/// `|__p| …` from a pointer to one class to a pointer to another one that is part of it, or has it as a part.
pub fn step(from: &str, to: &str, ctx: &Ctx<'_>) -> Result<String, String> {
    let (a, b) = (types::map_cpp_type(from, ctx), types::map_cpp_type(to, ctx));
    let up = known::base_path(from, to, ctx);
    Ok(match (up, known::base_path(to, from, ctx)) {
        (Some((_, true)), _) | (_, Some((_, true))) => format!("|__p: *mut {a}| __p as *mut {b}"),
        (Some((path, _)), _) => format!("|__p: *mut {a}| unsafe {{ &raw mut (*__p).{} }}", path.join(".")),
        (_, Some((path, _))) => format!("|__p: *mut {a}| __p.wrapping_byte_sub(std::mem::offset_of!({b}, {})) as *mut {b}", path.join(".")),
        _ if b == "()" => format!("|__p: *mut {a}| __p as *mut ()"),
        _ => return Err("pointer between classes that are not known".into()),
    })
}

/// A `shared_ptr`, `weak_ptr` or `unique_ptr` from what `node` gives.
fn pointer<'a>(ty: &str, said: &str, node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let from = types::map_cpp_type(&types::strip_cv(node.plain_type().trim_end_matches(['&', ' '])), ctx);
    let value = expr::draft_expr(node, ctx)?;
    if from == ty {
        return Ok(taken(&value, node));
    }
    if value.starts_with("std::ptr::null") || node.plain_type().contains("nullptr_t") {
        return Ok("Default::default()".into());
    }
    let inner = |raw: &str| {
        let raw = types::strip_cv(raw.trim_end_matches(['&', ' ']));
        raw.split_once('<').and_then(|(_, of)| types::split_top(of.strip_suffix('>')?, ",").first().map(|t| types::strip_cv(t))).unwrap_or_default()
    };
    let to_inner = inner(said);
    let Some((holder, _)) = types::smart(ty) else { return Err("no pointer".into()) };
    if from.starts_with('*') {
        let known = if holder == "CppShared" && knows_itself(&to_inner, ctx) { ".known()" } else { "" };
        return Ok(format!("<{ty}>::from_raw({value}){known}"));
    }
    let Some((has, _)) = types::smart(&from) else { return Err("pointer from something else".into()) };
    let from_inner = inner(node.plain_type());
    let value = taken(&value, node);
    let value = match (has, holder) {
        ("CppUnique", "CppShared") => format!("{value}.shared()"),
        ("CppWeak", _) => format!("{value}.lock()"),
        _ => value,
    };
    let value = if from_inner == to_inner || types::map_cpp_type(&from_inner, ctx) == types::map_cpp_type(&to_inner, ctx) { value } else { format!("{value}.part({})", step(&from_inner, &to_inner, ctx)?) };
    Ok(if holder == "CppWeak" { format!("{value}.weak()") } else { value })
}

/// What `node` gives, for a parameter of this type. Where a template passes it on, Clang shows no conversion.
fn argument<'a>(node: N<'a>, said: &str, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let value = expr::draft_expr(node, ctx)?;
    let own = known::said(node).into_owned();
    let own = own.as_str();
    let to = types::map_held(said, ctx);
    let from = types::map_cpp_type(&types::strip_cv(own.trim_end_matches(['&', ' '])), ctx);
    if types::held(said).is_some() {
        let place = types::map_cpp_type(&types::strip_cv(said.trim_end_matches(['&', ' '])), ctx);
        if place == from {
            return Ok(lent(&value, node, said, ctx));
        }
        if !types::strip_cv(own).starts_with("std::") && known::base_path(own, said, ctx).is_some() {
            return Ok(format!("({})((&raw const {value}).cast_mut())", step(&types::strip_cv(own.trim_end_matches(['&', ' '])), &types::strip_cv(said.trim_end_matches(['&', ' '])), ctx)?));
        }
        // The converted value lives until the call is over.
        let made = argument(node, &types::strip_cv(said.trim_end_matches(['&', ' '])), ctx)?;
        return Ok(format!("(&{}{{ {made} }} as {to})", if to.starts_with("*const") { "" } else { "mut " }));
    }
    if from == to {
        return Ok(if known::is_plain(&to) { value } else { taken(&value, node) });
    }
    if expr::bare(node).kind == "StringLiteral" && matches!(to.as_str(), "&'static str" | "String") && let Some(text) = text(node, &value, ctx) {
        return Ok(if to == "String" { format!("String::from({text})") } else { text });
    }
    if expr::bare(node).kind == "StringLiteral" && to.starts_with("*const ") {
        return Ok(expr::c_string(&value, &to));
    }
    if known::is_plain(&to) && known::is_plain(&from) && !to.starts_with(['*', '[']) && !from.starts_with(['*', '[']) {
        return Ok(format!("(({value}) as {to})"));
    }
    if to.starts_with('*') && (value.starts_with("std::ptr::null") || from.ends_with("nullptr_t")) {
        return Ok(types::default_value_for(&to));
    }
    if to.starts_with('*') && from.starts_with('*') {
        let clean = |t: &str| types::strip_cv(t.trim_end_matches(['*', '&', ' ', 'c', 'o', 'n', 's', 't']));
        return Ok(match step(&types::strip_cv(own.trim_end_matches(['*', ' '])), &types::strip_cv(said.trim_end_matches(['*', ' '])), ctx) {
            Ok(way) if clean(said) != clean(own) => format!("({way})({value})"),
            _ if to[1..].trim_start_matches("const").trim_start_matches("mut") == from[1..].trim_start_matches("const").trim_start_matches("mut") => format!("(({value}) as {to})"),
            Err(e) => return Err(e),
            Ok(_) => format!("(({value}) as {to})"),
        });
    }
    if types::smart(&to).is_some() {
        return pointer(&to, said, node, ctx);
    }
    if to.starts_with(types::FUNCTION) {
        return Ok(function(&to, node, &value, ctx));
    }
    if to == "String" && let Some(t) = text(node, &value, ctx) {
        return Ok(format!("({t}).to_string()"));
    }
    if to == "&'static str" && from == "String" {
        return Ok(format!("{}(&{value})", ctx.own("cpp_view")));
    }
    if to.starts_with("Option<") && to != from {
        let inner = types::strip_cv(said).split_once('<').and_then(|(_, of)| of.strip_suffix('>').map(str::to_owned)).unwrap_or_default();
        return if value == "None" || from.ends_with("nullopt_t") { Ok("None".into()) } else { Ok(format!("Some({})", argument(node, &inner, ctx)?)) };
    }
    if super::streams::is(&to) {
        return library_object(&to, said, &[node], ctx);
    }
    if !ctx.expanding_ctor && ctx.known.records(said).first().is_some_and(|r| ctx.known.places.class(r.id).is_some()) {
        ctx.expanding_ctor = true;
        let made = made_object(&types::strip_cv(said), &to, &[node], ctx);
        ctx.expanding_ctor = false;
        return made;
    }
    Err(format!("`{}` for a `{}`", own, said))
}

fn made_object<'a>(of: &str, ty: &str, given: &[N<'a>], ctx: &mut Ctx<'a>) -> Result<String, String> {
    let at = ctx.place.take();
    let nothing = |at: Option<String>, ctx: &Ctx<'a>| at.map_or_else(|| types::default_value_for(ty), |at| default_at(ty, Some(&of), &at, ctx));
    if known::is_plain(ty) {
        return match given {
            [] => Ok(types::default_value_for(ty)),
            [v] => Ok(format!("(({}) as {ty})", expr::draft_expr(v, ctx)?)),
            _ => Err("several values for one number".into()),
        };
    }
    if let [v] = given && types::map_cpp_type(v.plain_type(), ctx) == ty {
        return Ok(taken(&expr::draft_expr(v, ctx)?, *v));
    }
    if let Some(kind) = super::keys::own_name(ty).filter(|k| matches!(*k, "CppThread" | "CppCount" | "CppMutex" | "CppSignal")) {
        return waits(kind, ty, of, given, ctx);
    }
    if let Some(parts) = types::parts(ty) && let Some((_, says)) = of.split_once('<') && let Some(says) = says.strip_suffix('>') && parts.len() == given.len() {
        let says = types::split_top(says, ",");
        let all = given.iter().zip(&says).map(|(g, said)| argument(*g, said.trim(), ctx)).collect::<Result<Vec<_>, _>>()?;
        return Ok(types::tuple(&all));
    }
    if ty == "String" && let [v] = given && types::map_cpp_type(v.plain_type(), ctx).starts_with("[i8; ") {
        let value = expr::draft_expr(v, ctx)?;
        return text(*v, &value, ctx).map(|t| format!("({t}).to_string()")).ok_or_else(|| "a text from a table".into());
    }
    if ty.contains(['<', '[']) || ty == "String" || ty.starts_with(super::library::MODULE) {
        return if given.is_empty() { Ok(types::default_value_for(ty)) } else if ty.starts_with(super::library::MODULE) {
            let args = given.iter().map(|g| expr::draft_expr(g, ctx)).collect::<Result<Vec<_>, _>>()?;
            Ok(super::library::construct(ty, given, &args, ctx))
        } else if let [v] = given {
            argument(*v, of, ctx)
        } else {
            Err(format!("a `{of}` that is made from values"))
        };
    }
    let class = ctx.known.records(of).first().copied();
    let params = |c: N<'a>| -> Vec<N<'a>> { c.inner().iter().filter(|p| p.kind == "ParmVarDecl").copied().collect() };
    let all = class.map(known::made).unwrap_or_default();
    let mut fit: Vec<_> = all.iter().filter(|(_, c)| {
        let p = params(*c);
        given.len() <= p.len() && p[given.len()..].iter().all(|p| !p.inner().is_empty())
    }).cloned().collect();
    if fit.len() > 1 {
        let same = |c: N<'a>| params(c).iter().zip(given).all(|(p, g)| {
            types::map_cpp_type(p.plain_type().trim_end_matches(['&', ' ']), ctx) == types::map_cpp_type(g.plain_type(), ctx)
        });
        let exact: Vec<_> = fit.iter().filter(|(_, c)| same(*c)).cloned().collect();
        if exact.is_empty() {
            // The one that takes all of them after a conversion.
            fit.retain(|(_, c)| !ctx.expanding_ctor && {
                ctx.expanding_ctor = true;
                let all = params(*c).iter().zip(given).all(|(p, g)| argument(*g, p.plain_type(), ctx).is_ok());
                ctx.expanding_ctor = false;
                all
            });
        } else {
            fit = exact;
        }
    }
    let (new, ctor) = match (fit.as_slice(), given) {
        ([one], _) => one.clone(),
        ([], []) if all.is_empty() => return Ok(nothing(at, ctx)),
        _ => return Err(format!("constructor of `{of}` that is not clear")),
    };
    if ctor.is_defaulted && given.is_empty() {
        return Ok(nothing(at, ctx));
    }
    let mut args = Vec::new();
    for (i, p) in params(ctor).iter().enumerate() {
        let Some(g) = given.get(i) else { args.push(known::default_argument(ctor.id, i, ctx)?); continue };
        args.push(argument(*g, p.plain_type(), ctx).map_err(|e| format!("argument of a constructor of `{of}`: {e}"))?);
    }
    Ok(call_new(&format!("{ty}::{new}"), args, at, ctx))
}

pub fn draft_new<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let made = node.plain_type().trim_end().strip_suffix('*').unwrap_or_default().trim();
    // `new (place) T(…)`: Clang names the place after the object.
    if let [before @ .., place] = node.inner() && place.plain_type() == "void *" && place.kind == "ImplicitCastExpr" && made != "void *" {
        let ty = types::map_cpp_type(made, ctx);
        let value = match before.last() {
            Some(init) => value_at(*init, made, "__at".into(), ctx)?,
            None => types::default_value_for(&ty),
        };
        return Ok(format!("{{ let __at = ({}).cast::<{ty}>(); {} __at }}", expr::draft_expr(place, ctx)?, put("__at", &value, ctx)));
    }
    let Some(inner) = node.inner().first() else {
        let ty = types::map_cpp_type(made, ctx);
        return Ok(format!("Box::into_raw(Box::<{ty}>::new({}))", types::default_value_for(&ty)));
    };
    // `new T[n]`
    if inner.kind != "CXXConstructExpr" && known::is_plain(&types::map_cpp_type(inner.plain_type(), ctx)) && !inner.plain_type().ends_with('*')
        && types::strip_cv(inner.plain_type()) != types::strip_cv(made) && inner.plain_type().starts_with("unsigned long") {
        let ty = types::map_cpp_type(made, ctx);
        let value = if known::placed(made, ctx) { return Err("table of objects that know their place".into()) } else { types::default_value_for(&ty) };
        return Ok(format!("Box::into_raw((0..{}).map(|_| {value}).collect::<Box<[{ty}]>>()).cast::<{ty}>()", expr::draft_expr(inner, ctx)?));
    }
    if known::placed(inner.plain_type(), ctx) {
        let val = value_at(*inner, inner.plain_type(), "__at".into(), ctx)?;
        return Ok(format!("{}(|__at| {val})", ctx.own("cpp_new")));
    }
    let val = expr::draft_expr(inner, ctx)?;
    Ok(format!("Box::into_raw(Box::new({val}))"))
}

pub fn draft_delete<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let inner = node.inner().first().ok_or("empty CXXDeleteExpr")?;
    let ptr = expr::draft_expr(inner, ctx)?;
    if let Some(class) = dispatch::real(inner.plain_type(), ctx) {
        return Ok(format!("unsafe {{ {class}::cpp_delete({ptr}) }}"));
    }
    Ok(format!("unsafe {{ if !({ptr}).is_null() {{ drop(Box::from_raw({ptr})); }} }}"))
}
