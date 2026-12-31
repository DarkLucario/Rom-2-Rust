//! Texts of wider letters: `std::u16string` and its like are a `Vec` of them, a view is a pointer with a length.
use super::{Ctx, class, expr, types};
use crate::ast::N;

/// The letter that a text is made of and if it is only a view, for all but the usual `char`.
fn letter(base: &str) -> Option<(&'static str, bool)> {
    let name = base.trim_start_matches("::").strip_prefix("std::")?;
    let of = |c: &str| Some(match c { "char16_t" | "wchar_t" => "u16", "char32_t" => "u32", "char8_t" => "u8", _ => return None });
    if let Some((kind @ ("basic_string" | "basic_string_view"), rest)) = name.split_once('<') {
        return Some((of(types::split_top(rest.strip_suffix('>')?, ",").first()?.trim())?, kind == "basic_string_view"));
    }
    let (kind, view) = name.strip_suffix("_view").map_or((name, false), |k| (k, true));
    Some((match kind { "u16string" | "wstring" => "u16", "u32string" => "u32", "u8string" => "u8", _ => return None }, view))
}

pub fn kind(base: &str) -> Option<String> {
    letter(base).map(|(of, view)| if view { format!("*const [{of}]") } else { format!("Vec<{of}>") })
}

/// A text or a view, made from what C++ allows.
pub fn made<'a>(said: &str, given: &[N<'a>], ctx: &mut Ctx<'a>) -> Option<Result<String, String>> {
    let (of, view) = letter(&types::strip_cv(said))?;
    Some(from(of, view, given, ctx))
}

fn from<'a>(of: &str, view: bool, given: &[N<'a>], ctx: &mut Ctx<'a>) -> Result<String, String> {
    let given: Vec<N<'a>> = given.iter().filter(|g| g.kind != "CXXDefaultArgExpr").copied().collect();
    let (list, span) = (format!("Vec<{of}>"), format!("*const [{of}]"));
    let kind = |n: N<'a>, ctx: &Ctx<'a>| types::map_cpp_type(&types::strip_cv(n.plain_type().trim_end_matches(['&', ' '])), ctx);
    let number = |t: &str| matches!(t, "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64");
    let done = |shown: String| if view { format!("unsafe {{ {shown} }}") } else { format!("unsafe {{ (*{shown}).to_vec() }}") };
    match given.as_slice() {
        [] => Ok(if view { format!("(&[] as {span})") } else { format!("<{list}>::new()") }),
        [one] => {
            let (value, is) = (if one.kind == "CXXStdInitializerListExpr" { expr::listed(one, ctx)? } else { expr::draft_expr(one, ctx)? }, kind(*one, ctx));
            if is == list {
                Ok(if view { format!("std::ptr::slice_from_raw_parts({}(&{value}), {value}.len())", ctx.own("cpp_wide")) } else { class::taken(&value, *one) })
            } else if is == span {
                Ok(done(value))
            } else if one.kind == "CXXStdInitializerListExpr" {
                Ok(format!("<{list}>::from({value})"))
            } else if expr::pointee(&is).is_some_and(|p| p.0 == of) {
                Ok(done(format!("{{ let __p = ({value}) as *const {of}; std::ptr::slice_from_raw_parts(__p, {}(__p)) }}", ctx.own("cpp_length"))))
            } else {
                Err(format!("text of {of} from {is}"))
            }
        }
        [one, two] => {
            let (a, b) = (expr::draft_expr(one, ctx)?, expr::draft_expr(two, ctx)?);
            let (x, y) = (kind(*one, ctx), kind(*two, ctx));
            if super::keys::walks(&x) && super::keys::walks(&y) && !view {
                // One of the two places may be of the kind that changes nothing.
                if let (Some((p, _)), Some((q, _))) = (expr::pointee(&x), expr::pointee(&y)) && p == q {
                    return Ok(format!("{}(({a}) as *const {p}, ({b}) as *const {p}).map(|c| c as {of}).collect::<{list}>()", ctx.own("cpp_between")));
                }
                Ok(format!("{}(({a}) as {y}, {b}).map(|c| c as {of}).collect::<{list}>()", ctx.own("cpp_between")))
            } else if x.starts_with('*') && number(&y) {
                Ok(done(format!("std::ptr::slice_from_raw_parts(({a}) as *const {of}, ({b}) as usize)")))
            } else if number(&x) && number(&y) && !view {
                Ok(format!("vec![({b}) as {of}; ({a}) as usize]"))
            } else {
                Err(format!("text of {of} from {x} and {y}"))
            }
        }
        _ => Err(format!("text of {of} from several things")),
    }
}

/// What only a text can do of what a `Vec` is asked. `p0` is a pointer to it.
pub fn method(owner: &str, name: &str, given: &[String], result: &str) -> Option<String> {
    let of = owner.strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')).or_else(|| owner.strip_prefix("*const [").and_then(|t| t.strip_suffix(']'))).filter(|t| matches!(*t, "u8" | "u16" | "u32"))?;
    let own = owner.starts_with("Vec<");
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    let number = |i: usize| matches!(ty(i), "i32" | "u32" | "u64" | "i64");
    let me = if own { "(&(*p0)[..])" } else { "(&**p0)" };
    // Letters of a parameter.
    let what = |i: usize| -> Option<String> {
        let t = ty(i).trim_start_matches('&');
        let value = if ty(i).starts_with('&') { format!("(*p{i})") } else { format!("p{i}") };
        Some(if t == format!("Vec<{of}>") { format!("(&{value}[..])") }
            else if t == format!("*const Vec<{of}>") || t == format!("*const [{of}]") { format!("(&(*{value})[..])") }
            else if t == format!("*const *const [{of}]") { format!("(&**{value})") }
            else if t == format!("*const {of}") || t == format!("*mut {of}") { format!("std::slice::from_raw_parts({value}, cpp_length({value}.cast_const()))").replace(".cast_const()", if t.starts_with("*mut") { ".cast_const()" } else { "" }) }
            else if t == of { format!("(&[{value}][..])") } else { return None })
    };
    let from = |i: usize, usual: &str| if n > i { format!("p{i} as usize") } else { usual.to_owned() };
    let gives = |all: String| if result.starts_with("*const [") { format!("&raw const *{all}") } else { format!("({all}).to_vec()") };
    let more = |i: usize| Some(format!("let more = {}.to_vec(); (*p0).extend(more); {}", what(i)?, if result == "()" { "" } else { "p0" }));
    Some(match name {
        _ if name.starts_with("operator basic_string_view") && n == 1 => "std::ptr::slice_from_raw_parts(cpp_wide(&*p0), (*p0).len())".into(),
        "length" if n == 1 => format!("{me}.len() as {result}"),
        "c_str" if n == 1 && own => format!("cpp_wide(&*p0) as {result}"),
        "substr" if n <= 3 && (1..n).all(number) => gives(format!("{{ let (all, from) = ({me}, {}); &all[from..from + (all.len() - from).min({})] }}", from(1, "0"), from(2, "usize::MAX"))),
        "find" if n == 2 || n == 3 && number(2) => format!("let (all, what, from) = ({me}, {}, {}); if from > all.len() {{ return u64::MAX; }} if what.is_empty() {{ return from as u64; }} all[from..].windows(what.len()).position(|w| w == what).map_or(u64::MAX, |i| (i + from) as u64)", what(1)?, from(2, "0")),
        "rfind" if n == 2 => format!("let (all, what) = ({me}, {}); if what.len() > all.len() {{ return u64::MAX; }} (0..=all.len() - what.len()).rev().find(|i| all[*i..].starts_with(what)).map_or(u64::MAX, |i| i as u64)", what(1)?),
        "starts_with" | "ends_with" if n == 2 => format!("{me}.{name}({})", what(1)?),
        "compare" if n == 2 => format!("{me}.cmp({}) as i32", what(1)?),
        "copy" if (3..=4).contains(&n) && number(2) => format!("let (all, from) = ({me}, {}); let n = (all.len() - from).min(p2 as usize); std::ptr::copy(all[from..].as_ptr(), p1, n); n as {result}", from(3, "0")),
        "append" | "operator+=" if n == 2 && own => more(1)?,
        "append" if n == 3 && own && number(1) && ty(2) == of => "(*p0).extend(std::iter::repeat_n(p2, p1 as usize)); p0".into(),
        "erase" if own && (2..=3).contains(&n) && (1..n).all(number) => format!("let from = p1 as usize; let to = from + ((*p0).len() - from).min({}); (*p0).drain(from..to); p0", from(2, "usize::MAX")),
        "operator=" | "assign" if n == 2 && own => format!("let all = {}.to_vec(); *p0 = all; p0", what(1)?),
        _ => return None,
    })
}

/// Comparing and joining texts of wide letters.
pub fn free(name: &str, given: &[String], result: &str) -> Option<String> {
    let [a, b] = given else { return None };
    let letters = |t: &str, p: &str| -> Option<String> {
        ["u8", "u16", "u32"].into_iter().find_map(|of| Some(if t == format!("*const Vec<{of}>") { format!("(&(*{p})[..])") }
            else if t == format!("Vec<{of}>") { format!("(&{p}[..])") } else if t == format!("*const [{of}]") { format!("(&*{p})") }
            else if t == format!("*const {of}") { format!("std::slice::from_raw_parts({p}, cpp_length({p}))") } else { return None }))
    };
    let (a, b) = (letters(a, "p0")?, letters(b, "p1")?);
    Some(match name {
        "operator==" | "operator!=" | "operator<" if result == "bool" => format!("{a} {} {b}", &name[8..]),
        "operator+" if result.starts_with("Vec<") => format!("[{a}, {b}].concat()"),
        _ => return None,
    })
}
