//! Boost's sets and maps of ranges, `std::reverse_iterator` and `boost::iterator_range`, which `spans.rs` has in Rust.
use super::{Ctx, keys, types};

const ICL: &str = "boost::icl::";

/// The Rust type of one of them.
pub fn kind(base: &str, ctx: &Ctx<'_>) -> Option<String> {
    let held = |t: &str| Some(types::map_held(t.trim(), ctx)).filter(|t| t != "_");
    let args = |rest: &str| -> Option<Vec<String>> { Some(types::split_top(rest.strip_suffix('>')?, ",").into_iter().map(|t| t.trim().to_owned()).collect()) };
    if let Some(rest) = base.strip_prefix("std::reverse_iterator<") {
        return Some(format!("{}<{}>", ctx.own("CppBack"), held(args(rest)?.first()?)?));
    }
    if let Some(rest) = base.strip_prefix("std::bitset<") {
        if rest.ends_with("::reference") {
            return Some(ctx.own("CppBit"));
        }
        let n: usize = rest.strip_suffix('>')?.trim_end_matches(['U', 'L', 'u', 'l']).parse().ok()?;
        return Some(format!("{}<{n}, {}>", ctx.own("CppBits"), n.div_ceil(64)));
    }
    if let Some(rest) = base.strip_prefix("boost::iterator_range<") {
        return Some(format!("{}<{}>", ctx.own("CppRange"), held(args(rest)?.first()?)?));
    }
    // What `&` and `-` give is written as a condition on their types: `enable_if<is_…<A, B>, A>::type`.
    if let Some(at) = base.find("enable_if<is_").filter(|at| base[..*at].trim_start_matches("typename ").trim_start_matches(ICL).is_empty()) {
        let all = args(base[at + "enable_if<".len()..].strip_suffix("::type")?)?;
        let is = all.get(1)?;
        let whole = if is.starts_with("interval_") { format!("{ICL}{is}") } else { is.clone() };
        return kind(&whole, ctx);
    }
    let rest = base.strip_prefix(ICL)?;
    if rest == "interval_bounds" || rest == "bound_type" {
        return Some("u8".into());
    }
    let (name, rest) = rest.split_once('<')?;
    let args = args(rest)?;
    match name {
        "discrete_interval" | "right_open_interval" => Some(format!("{}<{}>", ctx.own("CppSpan"), held(&args[0])?)),
        "interval_set" if fits(args.get(2)) => Some(format!("{}<{}>", ctx.own("CppSpans"), held(&args[0])?)),
        "interval_map" if args.get(2).is_none_or(|t| t.ends_with("partial_absorber")) && fits(args.get(6)) => {
            keys::hashed(args.get(1)?, None, ctx);
            Some(format!("{}<{}, {}>", ctx.own("CppSpanMap"), held(&args[0])?, held(&args[1])?))
        }
        "interval_base_set" | "interval_base_map" => kind(args.first()?, ctx),
        _ => None,
    }
}

/// If the ranges themselves are of a kind that is here.
fn fits(of: Option<&String>) -> bool {
    of.is_none_or(|t| ["discrete_interval<", "right_open_interval<"].iter().any(|k| t.contains(k)))
}

fn at(ty: &str) -> &str {
    ty.strip_prefix("*const ").or_else(|| ty.strip_prefix("*mut ")).or_else(|| ty.strip_prefix('&')).unwrap_or(ty)
}

/// Which of them a type is, also behind a pointer, and what it is made of.
fn which(ty: &str) -> Option<(&str, Vec<&str>)> {
    let own = at(ty);
    let name = keys::own_name(own).filter(|n| matches!(*n, "CppSpan" | "CppSpans" | "CppSpanMap" | "CppBack" | "CppRange" | "CppBits" | "CppBit"))?;
    if name == "CppBit" { return Some((name, Vec::new())) }
    Some((name, types::split_top(own.split_once('<')?.1.strip_suffix('>')?, ",").into_iter().map(str::trim).collect()))
}

fn is(ty: &str, name: &str) -> bool {
    which(ty).is_some_and(|(n, _)| n == name)
}

fn value(i: usize, ty: &str) -> String {
    if ty.starts_with(['*', '&']) { format!("(*p{i})") } else { format!("p{i}") }
}

/// `+=`, `-=` and `&=` of a set or map with whatever stands on the right.
fn changed(to: &str, given: &[String], op: &str) -> Option<String> {
    let (of, args) = which(&given[0])?;
    let (from, v) = (given.get(1)?, value(1, given.get(1)?));
    let one = is(from, "CppSpan");
    if !one && !is(from, "CppSpans") && of == "CppSpans" { return None }
    Some(match (of, op) {
        ("CppSpans", "+") => if one { format!("{to}.add({v});") } else { format!("{to}.add_all(&{v});") },
        ("CppSpans", "-") => if one { format!("{to}.take(&{v});") } else { format!("{to}.take_all(&{v});") },
        ("CppSpans", "&") => if one { format!("{to} = {to}.both(&{v});") } else { format!("{to} = {to}.both_all(&{v});") },
        ("CppSpanMap", "-") if one => format!("{to}.take(&{v});"),
        ("CppSpanMap", "-") if is(from, "CppSpans") => format!("for one in {v}.each().copied().collect::<Vec<_>>() {{ {to}.take(&one); }}"),
        ("CppSpanMap", "+") if types::parts(at(from)).is_some() => added(to, &v, args.get(1)?)?,
        _ => return None,
    })
}

/// Puts a value to those that are in the range.
fn added(to: &str, pair: &str, of: &str) -> Option<String> {
    let whole = matches!(of, "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64");
    let with = if whole { "*a = a.wrapping_add(*b)" } else if matches!(of, "f32" | "f64") { "*a += *b" } else { return None };
    Some(format!("let (of, v) = {pair}.clone(); {to}.add(of, v, |a, b| {with});"))
}

/// The body of a function of the library.
pub fn free(name: &str, given: &[String], result: &str) -> Option<String> {
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    if name == "make_iterator_range" && is(result, "CppRange") {
        return Some(if n == 1 { format!("let of = {}; CppRange(of.0, of.1)", value(0, ty(0))) } else { format!("CppRange({}, {})", value(0, ty(0)), value(1, ty(1))) });
    }
    if name == "make_reverse_iterator" && n == 1 && is(result, "CppBack") {
        return Some(format!("CppBack({})", value(0, ty(0))));
    }
    if n == 0 && result == "u8" {
        return Some(match name { "open" => "0", "left_open" => "1", "right_open" => "2", "closed" => "3", _ => return None }.into());
    }
    if n == 2 && ty(0) == "u8" && ty(1) == "u8" && result == "bool" && matches!(name, "operator==" | "operator!=") {
        return Some(format!("p0 {} p1", &name[8..]));
    }
    if name == "right_open" && n == 2 && is(result, "CppSpan") {
        return Some(format!("CppSpan {{ lo: {}, hi: {} }}", value(0, ty(0)), value(1, ty(1))));
    }
    let (a, b) = (value(0, ty(0)), value(1, ty(1)));
    let (kind, _) = which(ty(0))?;
    if kind == "CppBits" && n == 2 && result == at(ty(0)) && ty(1) == ty(0) && let op @ ("operator&" | "operator|" | "operator^") = name {
        return Some(format!("{a}.with(&{b}, |a, b| a {} b)", &op[8..]));
    }
    let back = |change: String| if result == "()" { change } else if result.starts_with('*') { format!("{change} p0 as {result}") } else { format!("{change} (*p0).clone()") };
    if let Some(op) = name.strip_prefix("operator").and_then(|o| o.strip_suffix('=')).filter(|o| matches!(*o, "+" | "-" | "&")) {
        return Some(back(changed("(*p0)", given, op)?));
    }
    Some(match (kind, name) {
        ("CppSpan", "first" | "lower") if n == 1 => format!("{a}.lo"),
        ("CppSpan", "last_next" | "upper") if n == 1 => format!("{a}.hi"),
        ("CppSpan", "last") if n == 1 => format!("{a}.hi.wrapping_sub(1)"),
        ("CppSpan", "length" | "size" | "cardinality") if n == 1 => format!("if {a}.empty() {{ 0 }} else {{ {a}.hi.wrapping_sub({a}.lo) as {result} }}"),
        (_, "is_empty") if n == 1 => format!("{a}.empty()"),
        (_, "clear") if n == 1 && kind != "CppSpan" => "(*p0).clear();".into(),
        (_, "interval_count" | "iterative_size") if n == 1 && kind != "CppSpan" => format!("{a}.count() as {result}"),
        ("CppSpan", "operator&") if n == 2 && is(ty(1), "CppSpan") => format!("{a}.both(&{b})"),
        ("CppSpan", "operator==" | "operator!=") if n == 2 && is(ty(1), "CppSpan") => format!("{}({a} == {b} || {a}.empty() && {b}.empty())", if name.ends_with("!=") { "!" } else { "" }),
        ("CppSpans", "operator==" | "operator!=") if n == 2 && is(ty(1), "CppSpans") => format!("{a} {} {b}", &name[8..]),
        ("CppSpan", "intersects") if n == 2 && is(ty(1), "CppSpan") => format!("!{a}.both(&{b}).empty()"),
        ("CppSpans", "contains" | "within") if n == 2 && is(ty(1), "CppSpans") => if name == "within" { format!("{b}.covers_all(&{a})") } else { format!("{a}.covers_all(&{b})") },
        (_, "contains") if n == 2 && is(ty(1), "CppSpan") => format!("{a}.covers(&{b})"),
        ("CppSpan", "contains") if n == 2 => format!("{a}.holds(&{b})"),
        (_, "contains") if n == 2 && which(ty(1)).is_none() => format!("{a}.find_one(&{b}) != {a}.end()"),
        ("CppSpans" | "CppSpanMap", "intersects") if n == 2 && is(ty(1), "CppSpan") => format!("{a}.meets(&{b})"),
        ("CppSpans", "intersects") if n == 2 && is(ty(1), "CppSpans") => format!("!{a}.both_all(&{b}).empty()"),
        (_, "operator&" | "operator-" | "operator+" | "operator|") if n == 2 && at(ty(0)) == result && kind != "CppSpan" => {
            let op = if name == "operator|" { "+" } else { &name[8..] };
            format!("let mut new = {a}.clone(); {} new", changed("new", given, op)?)
        }
        _ => return None,
    })
}

/// The body of a method. `p0` is a pointer to the object.
pub fn method(owner: &str, name: &str, given: &[String], result: &str) -> Option<String> {
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    if n == 1 && is(result, "CppBack") && matches!(name, "rbegin" | "crbegin" | "rend" | "crend") {
        let end = name.ends_with("rbegin");
        let text = matches!(owner, "String" | "&'static str") || owner.starts_with('*') || owner.starts_with('[') || owner.starts_with("Vec<");
        return Some(if owner.starts_with("std::collections::VecDeque<") {
            format!("CppBack(CppDequeAt::new(p0, {}))", if end { "(*p0).len()" } else { "0" })
        } else if text {
            let object = if owner.starts_with('*') { "(&**p0)" } else { "(*p0)" };
            format!("CppBack({object}.as_ptr().wrapping_add({}) as _)", if end { format!("{object}.len()") } else { "0".into() })
        } else if keys::kind(owner).is_some() || matches!(which(owner)?.0, "CppSpans" | "CppSpanMap") {
            format!("CppBack((*p0).{}())", if end { "end" } else { "begin" })
        } else {
            return None;
        });
    }
    let (kind, args) = which(owner)?;
    let back = |change: String| if result == "()" { change } else if result.starts_with('*') { format!("{change} p0 as {result}") } else { change };
    let v = value(1, ty(1));
    let place = keys::place(at(ty(1))).is_some();
    let one = is(ty(1), "CppSpan");
    let number = |i: usize| matches!(ty(i), "i32" | "u32" | "i64" | "u64");
    let on = |i: usize| if n > i { if ty(i) == "bool" { format!("p{i}") } else { format!("p{i} != 0") } } else { "true".into() };
    let same = at(ty(1)) == owner && n == 2;
    Some(match (kind, name) {
        ("CppBits", "test") if n == 2 => "(*p0).test(p1 as u64)".into(),
        ("CppBits", "operator[]") if n == 2 && number(1) => if result == "bool" { "(*p0).test(p1 as u64)".into() } else { "CppBit::of(p0, p1 as u64)".into() },
        ("CppBits", "set") if n == 1 => back("*p0 = CppBits::all(true);".into()),
        ("CppBits", "set") if n <= 3 && number(1) => back(format!("(*p0).put(p1 as u64, {});", on(2))),
        ("CppBits", "reset") if n == 1 => back("*p0 = CppBits::all(false);".into()),
        ("CppBits", "reset") if n == 2 && number(1) => back("(*p0).put(p1 as u64, false);".into()),
        ("CppBits", "flip") if n == 1 => back("*p0 = (*p0).turned();".into()),
        ("CppBits", "flip") if n == 2 && number(1) => back("let on = !(*p0).test(p1 as u64); (*p0).put(p1 as u64, on);".into()),
        ("CppBits", "count") if n == 1 => format!("(*p0).count() as {result}"),
        ("CppBits", "size") if n == 1 => format!("{} as {result}", args[0]),
        ("CppBits", "any") if n == 1 => "(*p0).count() != 0".into(),
        ("CppBits", "none") if n == 1 => "(*p0).count() == 0".into(),
        ("CppBits", "all") if n == 1 => format!("(*p0).count() == {}", args[0]),
        ("CppBits", "to_ulong" | "to_ullong") if n == 1 => format!("(*p0).0[0] as {result}"),
        ("CppBits", "operator~") if n == 1 => "(*p0).turned()".into(),
        ("CppBits", "operator<<") if n == 2 && number(1) => "(*p0).moved(p1 as i64)".into(),
        ("CppBits", "operator>>") if n == 2 && number(1) => "(*p0).moved(-(p1 as i64))".into(),
        ("CppBits", "operator&=" | "operator|=" | "operator^=") if same => back(format!("*p0 = (*p0).with(&{v}, |a, b| a {} b);", &name[8..9])),
        ("CppBits", "operator==") if same => format!("*p0 == {v}"),
        ("CppBit", "operator bool") if n == 1 => "(*p0).get()".into(),
        ("CppBit", "operator~") if n == 1 => "!(*p0).get()".into(),
        ("CppBit", "operator=") if n == 2 && ty(1) == "bool" => back("(*p0).put(p1);".into()),
        ("CppBit", "operator=") if same => back(format!("let on = {v}.get(); (*p0).put(on);")),
        ("CppBit", "flip") if n == 1 => back("let on = !(*p0).get(); (*p0).put(on);".into()),
        ("CppBack", "base") if n == 1 => "(*p0).0".into(),
        ("CppRange", "begin") if n == 1 => "(*p0).0".into(),
        ("CppRange", "end") if n == 1 => "(*p0).1".into(),
        ("CppRange", "empty") if n == 1 => "(*p0).0 == (*p0).1".into(),
        ("CppSpan", "lower") if n == 1 => format!("(*p0).lo{}", if result.starts_with('*') { return Some(format!("&raw mut (*p0).lo as {result}")) } else { "" }),
        ("CppSpan", "upper") if n == 1 => format!("(*p0).hi{}", if result.starts_with('*') { return Some(format!("&raw mut (*p0).hi as {result}")) } else { "" }),
        ("CppSpan", "bounds") if n == 1 => "2".into(),
        ("CppSpans" | "CppSpanMap", "begin" | "end" | "cbegin" | "cend") if n == 1 => format!("(*p0).{}()", name.trim_start_matches('c')),
        ("CppSpans" | "CppSpanMap", "empty") if n == 1 => "(*p0).empty()".into(),
        ("CppSpans" | "CppSpanMap", "clear") if n == 1 => "(*p0).clear();".into(),
        ("CppSpans" | "CppSpanMap", "iterative_size") if n == 1 => format!("(*p0).count() as {result}"),
        ("CppSpans", "size") if n == 1 => format!("(*p0).each().map(|one| one.hi.wrapping_sub(one.lo) as {result}).sum()"),
        ("CppSpans" | "CppSpanMap", "find") if n == 2 => if one { format!("(*p0).find(&{v})") } else { format!("(*p0).find_one(&{v})") },
        ("CppSpans" | "CppSpanMap", "lower_bound" | "upper_bound" | "equal_range") if n == 2 && one => format!("(*p0).{name}(&{v})"),
        ("CppSpans", "add" | "insert") if n == 2 && one && !result.starts_with('(') => back(format!("(*p0).add({v});")),
        ("CppSpans" | "CppSpanMap", "erase" | "subtract") if n == 2 && one => back(format!("(*p0).take(&{v});")),
        ("CppSpans" | "CppSpanMap", "erase") if n == 2 && place => if result == "()" { format!("(*p0).erase_at({v});") } else { format!("(*p0).erase_at({v})") },
        ("CppSpanMap", "set") if n == 2 && types::parts(at(ty(1))).is_some() => back(format!("let (of, v) = {v}.clone(); (*p0).set(of, v);")),
        ("CppSpanMap", "add") if n == 2 && types::parts(at(ty(1))).is_some() => back(added("(*p0)", &v, args.get(1)?)?),
        _ => return None,
    })
}

/// An object made from others. None when that is not known.
pub fn made(ty: &str, given: &[(String, String)]) -> Option<String> {
    let (kind, args) = which(ty)?;
    let name = ty.split('<').next()?;
    Some(match (kind, given) {
        (_, []) => format!("<{ty}>::default()"),
        ("CppSpan", [(a, _), (b, _)]) => format!("{name} {{ lo: ({a}) as {0}, hi: ({b}) as {0} }}", args[0]),
        ("CppSpan", [(a, _), (b, _), (c, _)]) => format!("<{ty}>::bound(({a}) as {0}, ({b}) as {0}, {c})", args[0]),
        ("CppBits", [(a, from)]) if matches!(from.as_str(), "i32" | "u32" | "i64" | "u64") => format!("<{ty}>::new(({a}) as u64)"),
        ("CppSpans", [(a, from)]) if is(from, "CppSpan") => format!("<{ty}>::from({a})"),
        // From one whose elements may change to one whose elements may not.
        ("CppBack", [(a, from)]) if is(from, "CppBack") => format!("{name}(({a}).0 as {})", args[0]),
        ("CppBack", [(a, _)]) => format!("{name}({a})"),
        ("CppRange", [(a, _), (b, _)]) => format!("{name}({a}, {b})"),
        _ => return None,
    })
}
