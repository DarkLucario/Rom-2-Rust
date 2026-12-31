//! `std::variant`: what it holds, and `std::visit`.

use super::{Ctx, class, expr, known, types};
use crate::ast::N;

fn plain(said: &str, ctx: &Ctx<'_>) -> String {
    types::map_cpp_type(&types::strip_cv(said.trim_end_matches(['&', '*', ' '])), ctx)
}

/// The types that a variant can hold.
fn kinds(ty: &str) -> Option<Vec<String>> {
    let of = ty.split_once("CppVariant<")?.1.strip_suffix('>')?;
    types::parts(of).map(|all| all.into_iter().map(str::to_owned).collect())
}

pub fn is(ty: &str) -> bool {
    ty.starts_with("crate::") && super::keys::own_name(ty) == Some("CppVariant")
}

/// Which one is `V`. C++ does not allow the question when there are two of it.
fn place(all: &[String], of: &str) -> Result<usize, String> {
    let mut fits = all.iter().enumerate().filter(|(_, k)| *k == of);
    match (fits.next(), fits.next()) {
        (Some((i, _)), None) => Ok(i),
        _ => Err(format!("`{of}` in a std::variant")),
    }
}

/// The variant `ty` that holds what `node` gives.
pub fn made<'a>(ty: &str, node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let all = kinds(ty).ok_or("std::variant of unknown types")?;
    let from = plain(node.plain_type(), ctx);
    let value = expr::draft_expr(node, ctx)?;
    if from == ty {
        return Ok(class::taken(&value, node));
    }
    if let Ok(at) = place(&all, &from) {
        let value = if known::is_plain(&from) { value } else { class::taken(&value, node) };
        return Ok(format!("<{ty}>::of::<{from}>({at}, {value})"));
    }
    // A text becomes the one that is a text, and a number the only number.
    let text = expr::bare(node).kind == "StringLiteral" || from.ends_with(" i8");
    let mut fits = all.iter().enumerate().filter(|(_, k)| if text { *k == "String" } else { known::is_plain(k) && known::is_plain(&from) && !k.starts_with('*') && *k != "bool" });
    let (Some((at, to)), None) = (fits.next(), fits.next()) else { return Err(format!("std::variant made from `{from}`")) };
    let value = if !text { format!("({value}) as {to}") } else if expr::bare(node).kind == "StringLiteral" { format!("String::from({})", expr::draft_expr(expr::bare(node), ctx)?) } else { format!("String::from_utf8_unchecked(std::ffi::CStr::from_ptr({value}).to_bytes().to_vec())") };
    Ok(format!("<{ty}>::of::<{to}>({at}, {value})"))
}

/// A value of one of the types as the variant `ty`.
pub fn kept(value: &str, from: &str, ty: &str) -> Option<String> {
    if from == ty || !is(ty) {
        return None;
    }
    let at = place(&kinds(ty)?, from).ok()?;
    Some(format!("<{ty}>::of::<{from}>({at}, {value})"))
}

/// `std::get_if`, `std::get`, `std::holds_alternative` and `std::visit`.
pub fn draft<'a>(callee: N<'a>, given: &[N<'a>], node: N<'a>, ctx: &mut Ctx<'a>) -> Option<Result<String, String>> {
    let target = callee.refers()?;
    let name = target.name();
    let on = *match name { "get_if" | "get" | "holds_alternative" => given.first()?, "visit" => given.get(1)?, _ => return None };
    let ty = plain(on.plain_type(), ctx);
    if !is(&ty) {
        return None;
    }
    let all = kinds(&ty)?;
    if name == "visit" {
        return Some(if given.len() == 2 { visit(given[0], on, &all, node, ctx) } else { Err("std::visit of several".into()) });
    }
    let asked = if name == "holds_alternative" {
        match ctx.known.places.asked.get(target.id) { Some(t) => plain(t, ctx), None => return Some(Err("std::holds_alternative of an unknown type".into())) }
    } else {
        plain(node.plain_type(), ctx)
    };
    Some(place(&all, &asked).and_then(|at| {
        let value = expr::draft_expr(on, ctx)?;
        Ok(match name {
            "get_if" => format!("(<{ty}>::get_if::<{asked}>({value}, {at}) as {})", types::map_cpp_type(node.plain_type(), ctx)),
            "get" => format!("(*<{ty}>::get::<{asked}>(&raw const {value}, {at}))"),
            _ => format!("({value}.index() == {at})"),
        })
    }))
}

/// Every type gets the lambda that takes it.
fn visit<'a>(with: N<'a>, on: N<'a>, all: &[String], node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    fn lambdas<'a>(n: N<'a>, out: &mut Vec<N<'a>>) {
        if n.kind == "LambdaExpr" { out.push(n) } else { n.inner().iter().for_each(|k| lambdas(*k, out)) }
    }
    let mut calls = Vec::new();
    lambdas(with, &mut calls);
    // Each way to call one of them, with what it takes.
    let mut ways: Vec<(N<'a>, Option<N<'a>>, String)> = Vec::new();
    for call in calls {
        let versions = super::templates::versions_of(call);
        let own = call.inner().iter().filter(|k| k.kind == "CXXRecordDecl").flat_map(|r| r.inner()).find(|k| k.kind == "CXXMethodDecl" && k.name() == "operator()");
        let takes = |m: &N<'a>| m.inner().iter().find(|p| p.kind == "ParmVarDecl").map(|p| p.plain_type().to_owned());
        if versions.is_empty() {
            ways.extend(own.and_then(takes).map(|t| (call, None, t)));
        } else {
            ways.extend(versions.iter().filter_map(|v| Some((call, Some(*v), takes(v)?))));
        }
    }
    let value = expr::draft_expr(on, ctx)?;
    let gives = types::map_cpp_type(node.plain_type(), ctx);
    let ty = plain(on.plain_type(), ctx);
    let mut arms = String::new();
    for (i, kind) in all.iter().enumerate() {
        // One that is written for the type comes before one with `auto`.
        let fits = |w: &&(N<'a>, Option<N<'a>>, String)| plain(&w.2, ctx) == *kind;
        let (call, version, takes) = ways.iter().filter(|w| w.1.is_none()).find(fits).or_else(|| ways.iter().find(fits)).ok_or_else(|| format!("std::visit without a lambda for `{kind}`"))?;
        let given = match types::held(takes) {
            Some(_) => format!("__at as {}", types::map_held(takes, ctx)),
            None => format!("(*__at).clone()"),
        };
        let run = super::templates::draft_closure_as(*call, *version, ctx)?;
        let end = if gives == "()" { ";" } else { "" };
        arms += &format!("{i} => {{ let __at = <{ty}>::get_if::<{kind}>(__on, {i}); ({run})({given}){end} }} ");
    }
    Ok(format!("{{ let __on = &raw const {value}; match (*__on).index() {{ {arms}_ => unreachable!() }} }}"))
}
