//! `boost::serialization`: `saves.rs` keeps the objects, and here each class of the project gets what that needs.
use super::{Ctx, class, dispatch, expr, known, types};
use crate::ast::{N, walk};

/// The Rust type of what belongs to it.
pub fn kind(base: &str, ctx: &Ctx<'_>) -> Option<String> {
    // Clang leaves out where it stands when the library itself says it.
    let base = if base.starts_with("guid_initializer<") { format!("archive::detail::extra_detail::{base}") } else { base.strip_prefix("boost::")?.to_owned() };
    let base = base.as_str();
    let of = |name: &str| base.strip_prefix(name).and_then(|r| r.strip_suffix('>')).map(|t| types::split_top(t, ",")[0].trim().to_owned());
    match base {
        "archive::binary_oarchive" => return Some(ctx.own("CppSaver")),
        "archive::binary_iarchive" => return Some(ctx.own("CppLoader")),
        "serialization::binary_object" => return Some(ctx.own("CppBytes")),
        _ => {}
    }
    if let Some(t) = of("serialization::nvp<") {
        return Some(format!("{}<{}>", ctx.own("CppRef"), types::map_held(&types::strip_cv(&t), ctx)));
    }
    let t = of("archive::detail::extra_detail::guid_initializer<")?;
    ctx.known.records(&t).into_iter().find(|r| ctx.known.places.class(r.id).is_some())?;
    kept(&t, ctx);
    Some(format!("{}<{}>", ctx.own("CppExport"), types::map_cpp_type(&t, ctx)))
}

fn archive(n: N<'_>, ctx: &Ctx<'_>) -> Option<bool> {
    let ty = types::map_cpp_type(&types::strip_cv(n.plain_type().trim_end_matches(['&', ' '])), ctx);
    match super::keys::own_name(&ty) {
        Some("CppSaver") => Some(true),
        Some("CppLoader") => Some(false),
        _ => None,
    }
}

/// `archive & x`, `archive << x`, `archive >> x`
pub fn operator<'a>(op: &str, kids: &[N<'a>], args: &[String], ctx: &Ctx<'a>) -> Option<String> {
    let ([to, x], [at, value], "operator&" | "operator<<" | "operator>>") = (kids, args, op) else { return None };
    let saves = archive(*to, ctx)?;
    kept(x.plain_type(), ctx);
    let does = ctx.own(if saves { "cpp_save" } else { "cpp_load" });
    let at = expr::address(at, "T &");
    Some(if x.category == "prvalue" || expr::is_made(*x) || value.starts_with("(&") {
        format!("(*{does}({at}, &raw const *&({value})))")
    } else {
        format!("(*{does}({at}, {}))", expr::address(value, "const T &"))
    })
}

/// The functions around it.
pub fn call<'a>(callee: N<'a>, given: &[N<'a>], node: N<'a>, ctx: &mut Ctx<'a>) -> Option<Result<String, String>> {
    let to = callee.refers().filter(|r| r.kind == "FunctionDecl" && ctx.known.places.project && ctx.known.places.value(r.id).is_none())?;
    match (to.name(), given) {
        ("base_object", [of]) => Some(based(*of, node, ctx)),
        ("split_member", [ar, of, _]) => {
            let saves = archive(*ar, ctx)?;
            let said = types::strip_cv(of.plain_type());
            let class = ctx.known.records(&said).into_iter().find(|r| ctx.known.places.class(r.id).is_some())?;
            let (way, m) = version(class, if saves { "save" } else { "load" }, saves, ctx)?;
            let name = class::method_name(m.id, m.name(), ctx);
            Some((|| {
                let (ar, of) = (expr::draft_expr(ar, ctx)?, expr::draft_expr(of, ctx)?);
                Ok(format!("(*{}.cast_mut()){way}.{name}({}, 0)", expr::address(&of, "const T &"), expr::address(&ar, "T &")))
            })())
        }
        _ => None,
    }
}

/// `base_object<Base>(*this)` is a cast.
fn based<'a>(of: N<'a>, node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let (from, to) = (types::strip_cv(of.plain_type()), types::strip_cv(node.plain_type().trim_end_matches(['&', ' '])));
    let value = expr::draft_expr(of, ctx)?;
    let (path, _) = known::base_path(&from, &to, ctx).ok_or("base_object of a class that is not a base")?;
    Ok(path.iter().fold(value, |v, p| format!("{v}.{p}")))
}

/// The version of a member template that takes this archive, and the way to the base class that has it.
fn version<'a>(class: N<'a>, name: &str, saves: bool, ctx: &Ctx<'a>) -> Option<(String, N<'a>)> {
    let takes = if saves { "binary_oarchive" } else { "binary_iarchive" };
    let own = class.inner().iter().filter(|t| t.kind == "FunctionTemplateDecl" && t.name() == name).flat_map(|t| t.inner())
        .find(|m| m.kind == "CXXMethodDecl" && super::templates::is_version(m) && m.inner().iter().any(|p| p.kind == "ParmVarDecl" && p.plain_type().contains(takes)));
    if let Some(m) = own {
        return Some((String::new(), *m));
    }
    dispatch::bases(class, ctx).into_iter().find_map(|(field, b)| version(b, name, saves, ctx).map(|(way, m)| (format!(".{field}{way}"), m)))
}

/// What `BOOST_CLASS_VERSION` says.
fn number(said: &str, ctx: &Ctx<'_>) -> u32 {
    ctx.known.records(&format!("boost::serialization::version<{said}>")).into_iter().filter(|r| r.name() == "version" && super::templates::arguments(*r).first().is_some_and(|a| types::strip_cv(a) == said)).flat_map(|r| r.inner())
        .filter(|t| matches!(t.kind, "TypedefDecl" | "TypeAliasDecl") && t.name() == "type")
        .find_map(|t| t.plain_type().rsplit_once('<')?.1.trim_end_matches('>').trim().parse().ok()).unwrap_or(0)
}

/// Makes sure that this type can be kept.
pub fn kept(said: &str, ctx: &Ctx<'_>) {
    let said = types::strip_cv(said.trim().trim_end_matches(['&', '*', ' ']));
    let said = match said.rfind(']') { Some(end) if end + 1 == said.len() && !said.ends_with(">]") => said.split('[').next().unwrap_or(&said).trim().to_owned(), _ => said };
    let known = ctx.known.clone();
    let Some(record) = known.records(&said).into_iter().find(|r| known.places.class(r.id).is_some()) else {
        if let Some((_, args)) = said.split_once('<') && let Some(args) = args.strip_suffix('>') {
            types::split_top(args, ",").into_iter().filter(|a| !a.contains("std::allocator<")).for_each(|a| kept(a, ctx));
        }
        return;
    };
    let ty = types::map_cpp_type(&said, ctx);
    let name = format!("{}{}", super::library::SAVED, types::mangle_template_type(&ty));
    if known::is_plain(&ty) || ty.starts_with(['[', '(', '*']) || super::library::has(&name, ctx) {
        return;
    }
    super::library::add(&name, String::new(), ctx);
    let (Some(save), Some(load)) = (version(record, "serialize", true, ctx), version(record, "serialize", false, ctx)) else {
        known.needs.borrow_mut().remove(&name);
        return;
    };
    let call = |(way, m): &(String, N<'_>), n: &str| format!("(*at){way}.{}(ar, {n})", class::method_name(m.id, m.name(), ctx));
    let full = &known.places.class(record.id).map_or(String::new(), |c| c.full.clone());
    let n = number(if full.is_empty() { &said } else { full }, ctx).max(number(&said, ctx));
    let own = |n: &str| ctx.own(n);
    // `load_construct_data`: without it the object is made as usual.
    let made = |name: &str| known.places.constructs.iter().find(|(at, of, _)| *at == name && types::map_cpp_type(of, ctx) == ty).and_then(|(.., id)| known.places.value(id)).cloned();
    let before = made("save_construct_data").map_or_else(String::new, |f| format!("    unsafe fn before(at: *mut Self, ar: &mut {}) {{ unsafe {{ {f}(ar, at, {n}); }} }}\n", own("CppSaver")));
    let make = made("load_construct_data").map_or_else(|| format!("at.write({});", class::default_at(&ty, Some(&said.as_str()), "at", ctx)), |f| format!("{f}(ar, at, {n});"));
    let whole = if dispatch::dynamic(record, ctx) {
        let (who, all) = (own("CppWho"), own("CppWhole"));
        format!("    unsafe fn whole(at: *mut Self) -> (*mut (), std::any::TypeId) {{ unsafe {{ let who = Self::cpp_part::<{who}>(at); (Self::cpp_part::<{all}>(at).cast(), std::mem::transmute::<*mut (), fn() -> std::any::TypeId>(who.cast())()) }} }}\n")
    } else { String::new() };
    let parts = dispatch::tests(record, ctx);
    let version = if n == 0 { String::new() } else { format!("let mut version = 0u32; <u32 as {}>::load(&mut version, ar); ", own("CppSaved")) };
    let code = format!("impl {trait_} for {ty} {{
    const KNOWN: bool = {knows};
    unsafe fn save(at: *mut Self, ar: &mut {saver}) {{ unsafe {{ ar.here(at); {says}{save}; }} }}
    unsafe fn load(at: *mut Self, ar: &mut {loader}) {{ unsafe {{ ar.here(at); {version}{load}; }} }}
    unsafe fn make(at: *mut Self, ar: &mut {loader}) {{ unsafe {{ {make} }} }}
{before}{whole}    unsafe fn parts(at: *mut Self, id: std::any::TypeId) -> *mut () {{ unsafe {{ if id == std::any::TypeId::of::<Self>() {{ return at.cast() }} {parts}std::ptr::null_mut() }} }}
}}", trait_ = own("CppSaved"), saver = own("CppSaver"), loader = own("CppLoader"), knows = class::knows_itself(&said, ctx),
        says = if n == 0 { String::new() } else { format!("ar.bytes(&{n}u32.to_le_bytes()); ") }, save = call(&save, &n.to_string()), load = call(&load, if n == 0 { "0" } else { "version" }));
    super::library::add(&name, code, ctx);
}

/// `load_construct_data(archive, T*, n)` and `save_construct_data` of the project: the name, `T`, and the function.
pub fn constructs<'a>(root: N<'a>, own: &dyn Fn(&str) -> bool) -> Vec<(&'a str, String, &'a str)> {
    walk(root).filter(|t| t.kind == "FunctionTemplateDecl" && matches!(t.name(), "load_construct_data" | "save_construct_data") && own(t.loc.file)).flat_map(|t| t.inner())
        .filter(|f| f.kind == "FunctionDecl" && f.inner().iter().any(|a| a.kind == "TemplateArgument"))
        .filter_map(|f| {
            let at = f.inner().iter().filter(|p| p.kind == "ParmVarDecl").nth(1)?;
            Some((f.name(), types::strip_cv(at.plain_type().trim_end_matches(['*', ' '])), f.id))
        }).collect()
}

