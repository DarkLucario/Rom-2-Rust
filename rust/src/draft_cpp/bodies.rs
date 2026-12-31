//! What functions of the C and C++ libraries do, in Rust. A use of a library has a function in `library.rs` with
//! its exact types; for the ones that are known here it also gets a body. The others say what is still missing.

/// The type behind a pointer.
pub(super) fn at(ty: &str) -> Option<&str> {
    ty.strip_prefix("*const ").or_else(|| ty.strip_prefix("*mut "))
}

fn number(ty: &str) -> bool {
    integer(ty) || matches!(ty, "f32" | "f64")
}

fn integer(ty: &str) -> bool {
    matches!(ty, "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "isize" | "usize")
}

/// Types whose values `==` compares as C++ does.
fn same(ty: &str) -> bool {
    ordered(ty) || super::keys::own_name(ty) == Some("CppShared")
}

/// Types that Rust can put in an order as C++ does.
fn ordered(ty: &str) -> bool {
    number(ty) || matches!(ty, "bool" | "String" | "&'static str") || ty.starts_with("*const ") || ty.starts_with("*mut ")
        || ty.strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')).is_some_and(ordered)
        || ty.strip_prefix('[').and_then(|t| t.rsplit_once(';')).is_some_and(|(t, _)| ordered(t))
}

/// A type that the project makes, not a library.
fn own_class(ty: &str) -> bool {
    ty.strip_prefix("crate::cpp::").is_some_and(|t| !t.starts_with("library::") && !t.starts_with("cpp_own::"))
}

/// What a function gave belongs to nobody else, so it goes on as it is. Some of it, like a `unique_ptr`, has no copy.
fn given_back(value: &str, from: &str, to: &str) -> Option<String> {
    if from == to { Some(value.to_owned()) } else { turned(value, from, to) }
}

/// `*place = value` between two types, where C++ converts numbers by itself.
fn turned(value: &str, from: &str, to: &str) -> Option<String> {
    if from == to {
        Some(if number(from) || from == "bool" { value.to_owned() } else { format!("({value}).clone()") })
    } else if integer(from) && number(to) || number(from) && matches!(to, "f32" | "f64") || from == "bool" && integer(to) {
        Some(format!("(({value}) as {to})"))
    } else {
        None
    }
}

/// A test that is a function or a kept lambda, called with `args`.
pub fn called(p: &str, ty: &str, args: &str) -> Option<String> {
    if ty.starts_with("Option<std::sync::Arc<dyn Fn(") {
        Some(format!("({p}.as_ref().unwrap())({args})"))
    } else if ty.starts_with("Option<fn(") {
        Some(format!("({p}.unwrap())({args})"))
    } else if ty.starts_with("impl Fn(") {
        Some(format!("{p}({args})"))
    } else {
        None
    }
}

/// The same as a yes or no, for `isdigit` gives a number.
fn holds(p: &str, ty: &str, args: &str) -> Option<String> {
    called(p, ty, args).map(|c| if ty.contains("-> i32") { format!("({c} != 0)") } else { c })
}

/// What it gives back.
fn gives(ty: &str) -> Option<String> {
    let from = ty.find("Fn(").or_else(|| ty.find("fn("))? + 2;
    let mut depth = 0;
    let end = ty[from..].char_indices().find(|(_, c)| { match c { '(' => depth += 1, ')' => depth -= 1, _ => {} } depth == 0 })?.0;
    let rest = ty[from + end + 1..].trim_start().strip_prefix("->")?.trim();
    Some(if ty.starts_with("Option<std::sync::Arc<") { rest.strip_suffix(">>")? } else if ty.starts_with("Option<") { rest.strip_suffix('>')? } else { rest }.to_owned())
}

/// The container that a `back_inserter` fills.
fn pushed(ty: &str) -> Option<&str> {
    (super::keys::own_name(ty) == Some("CppPush")).then(|| ty.split_once('<')?.1.strip_suffix('>')).flatten()
}

fn push(to: &str, of: &str, value: &str) -> String {
    format!("let v = {value}; (*{to}.0){}.push(v);", if of == "String" { ".as_mut_vec()" } else { "" })
}

/// The types that such a function takes.
pub fn takes(ty: &str) -> Option<Vec<String>> {
    let open = ty.find("Fn(").or_else(|| ty.find("fn("))? + 3;
    Some(super::types::split_top(&ty[open..open + ty[open..].char_indices().scan(1i32, |d, (i, c)| { match c { '(' | '<' | '[' => *d += 1, ')' | '>' | ']' => *d -= 1, _ => {} } Some((i, *d)) }).find(|(_, d)| *d == 0)?.0], ",").into_iter().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect())
}

/// How the parameter of such a function takes something that lies at the pointer `place`.
fn passed(ty: &str, i: usize, place: &str, elem: &str) -> Option<String> {
    let one = takes(ty)?.get(i)?.clone();
    if at(&one) == Some(elem) { Some(format!("{place} as {one}")) } else { turned(&format!("*{place}"), elem, &one) }
}

/// Functions of time and threads.
fn timed(name: &str, whole: &str, given: &[String], result: &str) -> Option<String> {
    use super::keys::own_name;
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let of = |i: usize| at(ty(i)).unwrap_or(ty(i));
    let value = |i: usize| if at(ty(i)).is_some() { format!("(*p{i})") } else { format!("p{i}") };
    let kind = |i: usize| own_name(of(i)).filter(|n| matches!(*n, "CppTime" | "CppWhen"));
    let n = given.len();
    // A point in time only wraps the span since its clock began.
    let gives = own_name(result);
    let inner = result.split_once("CppWhen<").and_then(|(_, t)| t.strip_suffix('>')).unwrap_or(result);
    let span = |i: usize| if kind(i) == Some("CppWhen") { format!("{}.0", value(i)) } else { value(i) };
    let done = |v: String| if gives == Some("CppWhen") { format!("CppWhen({v})") } else { v };
    Some(match name {
        "now" if n == 0 && gives == Some("CppWhen") => if whole.contains("system_clock") || !whole.contains("steady_clock") && !result.contains(", 1000000000>") { "cpp_wall()".into() } else { "cpp_steady()".into() },
        "duration_cast" | "time_point_cast" if n == 1 && kind(0).is_some() && gives.is_some() => done(format!("{}.cast()", span(0))),
        "to_time_t" if n == 1 && kind(0) == Some("CppWhen") => format!("{}.cast::<i64, 1, 1>().0", span(0)),
        "from_time_t" if n == 1 && gives == Some("CppWhen") => "CppWhen(CppTime::<i64, 1, 1>(*p0).cast())".replace("*p0", &value(0)),
        "sleep_for" if n == 1 && kind(0) == Some("CppTime") => format!("cpp_sleep({});", value(0)),
        "yield" if n == 0 => "std::thread::yield_now();".into(),
        "get_id" if n == 0 && result == "u64" => "cpp_thread_id()".into(),
        "zero" if n == 0 && gives == Some("CppTime") => "CppTime(0 as _)".into(),
        "operator+" | "operator-" if n == 2 && kind(0).is_some() && kind(1).is_some() && gives.is_some() => done(format!("{{ let a: {inner} = {}.cast(); let b: {inner} = {}.cast(); CppTime(a.0 {} b.0) }}", span(0), span(1), &name[8..])),
        "operator*" | "operator/" | "operator%" if n == 2 && kind(0) == Some("CppTime") && number(of(1)) && gives == Some("CppTime") => {
            let rep = result.split_once("CppTime<")?.1.split(',').next()?;
            format!("{{ let a: {result} = {}.cast(); CppTime(a.0 {} {} as {rep}) }}", value(0), &name[8..], value(1))
        }
        "operator*" if n == 2 && kind(1) == Some("CppTime") && number(of(0)) && gives == Some("CppTime") => {
            let rep = result.split_once("CppTime<")?.1.split(',').next()?;
            format!("{{ let a: {result} = {}.cast(); CppTime(a.0 * {} as {rep}) }}", value(1), value(0))
        }
        "operator/" if n == 2 && kind(0) == Some("CppTime") && kind(1) == Some("CppTime") && integer(result) => format!("{{ let (a, b) = ({}.cast::<i64, 1, 1000000000>(), {}.cast::<i64, 1, 1000000000>()); (a.0 / b.0) as {result} }}", value(0), value(1)),
        "operator<" | "operator>" | "operator<=" | "operator>=" | "operator==" | "operator!=" if n == 2 && kind(0).is_some() && kind(1) == kind(0) && result == "bool" => format!("{} {} {}", span(0), &name[8..], span(1)),
        "operator<=>" if n == 2 && kind(0).is_some() && kind(1) == kind(0) && result == "f32" => format!("{}.partial_cmp(&{}).map_or(f32::NAN, |o| o as i8 as f32)", span(0), span(1)),
        "operator<=>" if n == 2 && result == "f32" && of(0) == of(1) && ordered(of(0)) => format!("{}.partial_cmp(&{}).map_or(f32::NAN, |o| o as i8 as f32)", value(0), value(1)),
        "operator<" | "operator>" | "operator<=" | "operator>=" | "operator==" | "operator!=" if n == 2 && ty(0) == "f32" && ty(1) == "i32" && result == "bool" => format!("p0 {} p1 as f32", &name[8..]),
        _ if name.starts_with("operator\"\"") && n == 1 && gives == Some("CppTime") => "CppTime(p0 as _)".into(),
        _ => return None,
    })
}

/// The methods of time, locks and threads.
fn waiting(kind: &str, name: &str, given: &[String], result: &str) -> Option<String> {
    use super::keys::own_name;
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    let last = |i: usize| own_name(ty(i).trim_start_matches('&'));
    let value = |i: usize| if ty(i).starts_with('&') { format!("(*p{i})") } else { format!("p{i}") };
    let plain = |t: &str| t.trim_start_matches('&').to_owned();
    let lock = "(&raw const *p1).cast_mut()";
    let test = |i: usize| if ty(i) == "impl Sized" { None } else { called(&value(i), &plain(ty(i)), "") };
    Some(match (kind, name) {
        ("CppTime", "count") if n == 1 => "(*p0).0".into(),
        ("CppWhen", "time_since_epoch") if n == 1 => "(*p0).0.cast()".into(),
        ("CppTime", "operator+=" | "operator-=") if n == 2 && last(1) == Some("CppTime") => format!("let by: {} = {}.cast(); (*p0).0 {} by.0; {}", at(ty(0))?, value(1), &name[8..], if result == "()" { "" } else { "p0" }),
        ("CppWhen", "operator+=" | "operator-=") if n == 2 && last(1) == Some("CppTime") => format!("let mut by = (*p0).0; by = {}.cast(); (*p0).0.0 {} by.0; {}", value(1), &name[8..], if result == "()" { "" } else { "p0" }),
        ("CppMutex", "lock" | "unlock" | "lock_shared" | "unlock_shared") if n == 1 => format!("(*p0).{name}();"),
        ("CppMutex", "try_lock") if n == 1 => "(*p0).try_lock()".into(),
        ("CppLock", "lock" | "unlock") if n == 1 => format!("(*p0).{name}();"),
        ("CppLock", "try_lock") if n == 1 => "(*p0).try_lock()".into(),
        ("CppLock", "owns_lock" | "operator bool") if n == 1 => "(*p0).owns()".into(),
        ("CppSignal", "notify_one" | "notify_all") if n == 1 => "(*p0).notify();".into(),
        ("CppSignal", "wait") if n == 2 => format!("(*p0).wait({lock});"),
        ("CppSignal", "wait") if n == 3 && last(2) != Some("CppStop") => format!("(*p0).wait_until_true({lock}, || {});", test(2)?),
        ("CppSignal", "wait") if n == 4 && last(2) == Some("CppStop") => format!("(*p0).wait_or_stop({lock}, &p2, None, || {})", test(3)?).replace("&p2", if ty(2).starts_with('&') { "p2" } else { "&p2" }),
        ("CppSignal", "wait_for") if n == 3 && last(2) == Some("CppTime") => format!("(*p0).wait_for({lock}, {})", value(2)),
        ("CppSignal", "wait_for") if n == 4 && last(2) == Some("CppTime") => format!("(*p0).wait_for_true({lock}, {}, || {})", value(2), test(3)?),
        ("CppSignal", "wait_for") if n == 5 && last(2) == Some("CppStop") && last(3) == Some("CppTime") => format!("(*p0).wait_or_stop({lock}, {}, Some(std::time::Duration::from_nanos({}.cast::<i64, 1, 1000000000>().0.max(0) as u64)), || {})", if ty(2).starts_with('&') { "p2" } else { "&p2" }, value(3), test(4)?),
        ("CppSignal", "wait_until") if n == 3 && last(2) == Some("CppWhen") => format!("(*p0).wait_for({lock}, cpp_left({}))", value(2)),
        ("CppSignal", "wait_until") if n == 4 && last(2) == Some("CppWhen") => format!("(*p0).wait_for_true({lock}, cpp_left({}), || {})", value(2), test(3)?),
        ("CppVariant", "index") if n == 1 => format!("(*p0).index() as {result}"),
        ("CppThread", "join" | "detach") if n == 1 => format!("(*p0).{name}();"),
        ("CppThread", "joinable") if n == 1 => "(*p0).joinable()".into(),
        ("CppThread", "get_id") if n == 1 => "(*p0).id()".into(),
        ("CppThread", "request_stop") if n == 1 => "(*p0).stop().ask()".into(),
        ("CppThread", "get_stop_token" | "get_stop_source") if n == 1 => "(*p0).stop().clone()".into(),
        ("CppCount", "acquire" | "try_acquire") if n == 1 => format!("(*p0).{name}(){}", if result == "()" { ";" } else { "" }),
        ("CppCount", "try_acquire_for") if n == 2 && last(1) == Some("CppTime") => format!("(*p0).try_for(std::time::Duration::from_nanos({}.cast::<i64, 1, 1000000000>().0.max(0) as u64))", value(1)),
        ("CppCount", "release") if n <= 2 => format!("(*p0).release({});", if n == 2 { "p1 as i64" } else { "1" }),
        ("CppRef", _) if n == 1 && (name == "get" || name.starts_with("operator ")) && result.starts_with('*') => format!("(*p0).0 as {result}"),
        ("CppStop", "stop_requested") if n == 1 => "(*p0).asked()".into(),
        ("CppStop", "request_stop") if n == 1 => "(*p0).ask()".into(),
        ("CppStop", "get_token") if n == 1 => "(*p0).clone()".into(),
        _ => return None,
    })
}

/// Parameter `i` as something that goes into a text.
fn shown(i: usize, ty: &str, says: &[&str]) -> Option<String> {
    let (value, plain) = match at(ty) { Some(of) if !matches!(of, "i8" | "()") => (format!("(*p{i})"), of), _ => (format!("p{i}"), ty) };
    let said = says.get(i).map(|s| super::types::strip_cv(s.trim_end_matches(['&', ' '])));
    if said.as_deref() == Some("char") {
        return Some(format!("CppArg::Letter({} as u8)", if at(ty) == Some("i8") { format!("(*p{i})") } else { value }));
    }
    let known = number(plain) || super::keys::own_name(plain) == Some("CppJoined") || matches!(plain, "bool" | "String" | "&'static str" | "*const i8" | "*mut i8" | "*const ()" | "*mut ()") || plain.starts_with("[i8;");
    known.then(|| if at(ty) == Some("i8") && said.as_deref().is_some_and(|s| !s.ends_with('*')) { format!("(*p{i}).cpp_arg()") } else { format!("{value}.cpp_arg()") })
}

/// The body that makes a `ty` from something.
pub fn made(ty: &str, given: &[String]) -> Option<String> {
    if let Some(body) = super::machine::made(ty, given) {
        return Some(body);
    }
    if super::keys::own_name(ty) == Some("CppHeld") && given.len() == 2 {
        return Some("CppHeld::new(p0, p1)".into());
    }
    // A place in a stream, and all that is left from there on.
    let reads = |t: &str| t.ends_with("::CppReads") || t == "CppReads";
    match given {
        [stream] if reads(ty) && stream.ends_with("CppStream") => return Some("CppReads((&raw const *p0).cast_mut())".into()),
        [from, to] if reads(from) && reads(to) && ty == "String" => return Some("let _ = p1; String::from_utf8_unchecked(p0.rest())".into()),
        [from, to] if reads(from) && reads(to) && ty == "Vec<u8>" => return Some("let _ = p1; p0.rest()".into()),
        _ => {}
    }
    // The letters between two places.
    // One of them can be said as `const value_type*`.
    let letter = |t: &str| at(t).is_some_and(|t| matches!(t, "i8" | "u8") || t.ends_with("::value_type"));
    if let ("String", [from, to]) = (ty, given) && letter(from) && letter(to) {
        return Some("let (a, b) = (p0 as *const u8, p1 as *const u8); String::from_utf8_unchecked(std::slice::from_raw_parts(a, b.offset_from(a) as usize).to_vec())".into());
    }
    None
}

/// Functions of Windows itself. No other system has them, so there they find nothing.
fn windows(name: &str, given: &[String], result: &str) -> Option<String> {
    let text = |i: usize| given.get(i).is_some_and(|t| at(t) == Some("i8"));
    let there = |says: String, call: &str, none: &str| Some(format!("#[cfg(windows)] {{ unsafe extern \"system\" {{ {says} }} {call} }} #[cfg(not(windows))] {{ {none} }}"));
    match (name, given.len()) {
        ("GetModuleHandleA" | "LoadLibraryA", 1) if text(0) && result.starts_with("*mut ") => there(format!("fn {name}(n: *const i8) -> {result};"), &format!("{name}(p0)"), "std::ptr::null_mut()"),
        // Windows writes 408 bytes about itself. Nobody reads them, and what stands for that struct here may be smaller.
        ("WSAStartup", 2) if result == "i32" => Some("let _ = p1; #[cfg(windows)] { #[link(name = \"ws2_32\")] unsafe extern \"system\" { fn WSAStartup(v: u16, d: *mut u64) -> i32; } let mut about = [0u64; 64]; WSAStartup(p0, about.as_mut_ptr()) } #[cfg(not(windows))] { let _ = p0; 0 }".into()),
        ("WSACleanup" | "WSAGetLastError", 0) if result == "i32" => Some(format!("#[cfg(windows)] {{ #[link(name = \"ws2_32\")] unsafe extern \"system\" {{ fn {name}() -> i32; }} {name}() }} #[cfg(not(windows))] {{ 0 }}")),
        ("closesocket", 1) | ("shutdown", 2) if result == "i32" && given.iter().all(|t| integer(t)) => {
            let [says, args] = [["a: ", "b: "].iter().zip(given).map(|(a, t)| format!("{a}{t}")).collect::<Vec<_>>().join(", "), ["p0", "p1"][..given.len()].join(", ")];
            Some(format!("#[cfg(windows)] {{ #[link(name = \"ws2_32\")] unsafe extern \"system\" {{ fn {name}({says}) -> i32; }} {name}({args}) }} #[cfg(not(windows))] {{ -1 }}"))
        }
        ("FreeLibrary", 1) if result == "i32" => there(format!("fn {name}(h: {}) -> i32;", given[0]), "FreeLibrary(p0)", "0"),
        ("GetProcAddress", 2) if text(1) && result.starts_with("Option<fn(") => there(format!("fn {name}(h: {}, n: *const i8) -> usize;", given[0]), &format!("std::mem::transmute::<usize, {result}>({name}(p0, p1))"), "None"),
        _ => None,
    }
}

/// The body of a function that takes a whole container instead of two places in it.
pub fn over(name: &str, given: &[String], result: &str) -> Option<String> {
    let all = at(given.first()?)?;
    let row = all.strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')).or_else(|| all.strip_prefix('[').and_then(|t| t.rsplit_once(';')).map(|t| t.0.trim()));
    let queue = all.strip_prefix("std::collections::VecDeque<").and_then(|t| t.strip_suffix('>'));
    if let Some(e) = row.or(queue) && matches!(name, "any_of" | "all_of" | "none_of" | "for_each") && given.len() == 2 {
        let (f, a) = (&given[1], passed(&given[1], 0, "a", e)?);
        let each = |does: String| format!("for a in (*p0).iter() {{ let a = &raw const *a; {does} }}");
        return Some(if name == "for_each" {
            if result != "()" { return None }
            each(format!("{};", called("p1", f, &a)?))
        } else {
            format!("{} {}", each(format!("if {}({}) {{ return {}; }}", if name == "all_of" { "!" } else { "" }, holds("p1", f, &a)?, name == "any_of")), name != "any_of")
        });
    }
    // The rest as the function with two places does it.
    let place = format!("*const {}", row?);
    let mut two = vec![place.clone(), place];
    two.extend_from_slice(&given[1..]);
    let gives = if name == "transform" { two.get(2)?.clone() } else { result.to_owned() };
    let inner = free(name, "", &[], &two, &gives)?;
    let (from, to): (Vec<_>, Vec<_>) = (1..given.len()).map(|i| (format!("p{i}"), format!("p{}", i + 1))).unzip();
    let end = if gives == result { "" } else if result == "()" { ";" } else { return None };
    Some(format!("let ({},) = ({},); let all = &*p0; let p0 = all.as_ptr(); let p1 = p0.add(all.len()); {inner}{end}", to.join(", "), from.join(", ")))
}

/// The body of the function `name` with the parameters `p0`, `p1`, …, whose types C++ calls `says`.
pub fn free(name: &str, whole: &str, says: &[&str], given: &[String], result: &str) -> Option<String> {
    usual(name, whole, says, given, result).or_else(|| super::rest::free(name, given, result))
}

fn usual(name: &str, whole: &str, says: &[&str], given: &[String], result: &str) -> Option<String> {
    if let Some(body) = windows(name, given, result).or_else(|| super::files_free::body(name, given, result)).or_else(|| super::machine::free(name, given, result)) {
        return Some(body);
    }
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let elem = |i: usize| at(ty(i)).or_else(|| super::keys::place(ty(i))).unwrap_or("");
    let n = given.len();
    let math = matches!(result, "f32" | "f64") && n > 0 && given.iter().all(|t| number(t));
    let far = super::keys::place(ty(0)).is_some();
    // Two places in the same thing, which is a plain row or a container.
    let two = n >= 2 && (ty(0).starts_with('*') || far) && elem(0) == elem(1) && !elem(0).starts_with('[') && !elem(0).is_empty() && elem(0) != "()" && elem(0) != "_";
    let list = two && !far;
    let end_as_first = if ty(0) == ty(1) { "p1".to_owned() } else { format!("(p1 as {})", ty(0)) };
    // `i` is the place, `a` a pointer to what is there.
    let walk = |inner: &str| {
        let (here, next) = if far { ("i.get()", "i.next()") } else { ("i", "i.wrapping_add(1)") };
        format!("let mut i = p0; while i != {end_as_first} {{ let a = {here}; {inner} i = {next}; }}")
    };
    let back = |value: &str| if result == ty(0) { value.to_owned() } else { format!("{value} as {result}") };
    let e = elem(0);
    let date = |t: &str| at(t).and_then(super::keys::own_name) == Some("CppDate");
    let letters = |i: usize| match ty(i) {
        "*const String" | "*mut String" | "*const &'static str" => Some(format!("(*p{i}).as_bytes()")),
        "String" | "&'static str" => Some(format!("p{i}.as_bytes()")),
        _ => None,
    };
    let body = match name {
        "min" | "max" if n == 1 && ty(0).strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')) == Some(result) => {
            let less = |a: &str, b: &str| if ordered(result) { format!("{a} < {b}") } else { format!("{a}.cpp_less(&{b})") };
            format!("let mut all = p0.into_iter(); let mut a = all.next().unwrap(); for b in all {{ if {} {{ a = b; }} }} a", if name == "min" { less("b", "a") } else { less("a", "b") })
        }
        // A class of the project says it itself.
        "min" | "max" if n == 2 && (ordered(e) || own_class(e)) => {
            let (a, b) = if name == "min" { ("p1", "p0") } else { ("p0", "p1") };
            format!("if {} {{ p1 }} else {{ p0 }}", if ordered(e) { format!("*{a} < *{b}") } else { format!("(*{a}).cpp_less(&*{b})") })
        }
        "clamp" if n == 3 && ordered(e) => "if *p0 < *p1 { p1 } else if *p2 < *p0 { p2 } else { p0 }".into(),
        "swap" | "iter_swap" if n == 2 && ty(0) == ty(1) && ty(0).starts_with("*mut ") => "std::ptr::swap(p0, p1);".into(),
        // `std::begin(table)`; `ssize` and `size` give its length.
        "begin" | "cbegin" | "end" | "cend" if n == 1 && result.starts_with('*') && (elem(0).starts_with('[') || elem(0).starts_with("Vec<")) => {
            let first = if result.starts_with("*mut ") && ty(0).starts_with("*mut ") { "(*p0).as_mut_ptr()" } else { "(*p0).as_ptr()" };
            let at = if name.contains("end") { format!("{first}.wrapping_add((*p0).len())") } else { first.to_owned() };
            format!("{at} as {result}")
        }
        "size" | "ssize" if n == 1 && integer(result) && (elem(0).starts_with('[') || elem(0).starts_with("Vec<")) => format!("(*p0).len() as {result}"),
        "erase" if n == 2 && integer(result) && e.strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')).is_some_and(|t| same(t) && elem(1) == t) =>
            format!("let (all, v) = (&mut *p0, (*p1).clone()); let n = all.len(); all.retain(|a| *a != v); (n - all.len()) as {result}"),
        "erase_if" if n == 2 && integer(result) && let Some(of) = e.strip_prefix("std::collections::VecDeque<").or_else(|| e.strip_prefix("Vec<")).and_then(|t| t.strip_suffix('>')) =>
            format!("let all = &mut *p0; let n = all.len(); all.retain(|a| {{ let a = (&raw const *a).cast_mut(); !({}) }}); (n - all.len()) as {result}", holds("p1", ty(1), &passed(ty(1), 0, "a", of)?)?),
        "make_heap" | "push_heap" | "pop_heap" if (n == 2 || n == 3) && list => {
            let kind = ty(2).rsplit("::").next().unwrap_or("");
            let less = |a: &str, b: &str| Some(match n {
                3 if !kind.starts_with("std_less") && !kind.starts_with("std_greater") => called("p2", ty(2), &format!("{}, {}", passed(ty(2), 0, a, e)?, passed(ty(2), 1, b, e)?))?,
                _ => {
                    let (a, b) = if kind.starts_with("std_greater") { (b, a) } else { (a, b) };
                    if ordered(e) { format!("(*{a} < *{b})") } else if own_class(e) { format!("(*{a}).cpp_less(&*{b})") } else { return None }
                }
            });
            let up = format!("let mut i = n - 1; while i > 0 {{ let up = (i - 1) / 2; let (a, b) = (p0.add(up), p0.add(i)); if !{} {{ break; }} std::ptr::swap(a, b); i = up; }}", less("a", "b")?);
            let down = format!("loop {{ let mut c = 2 * i + 1; if c >= n {{ break; }} if c + 1 < n {{ let (a, b) = (p0.add(c), p0.add(c + 1)); if {} {{ c += 1; }} }} let (a, b) = (p0.add(i), p0.add(c)); if !{} {{ break; }} std::ptr::swap(a, b); i = c; }}", less("a", "b")?, less("a", "b")?);
            let n = format!("{end_as_first}.offset_from(p0) as usize");
            match name {
                "push_heap" => format!("let n = {n}; if n < 2 {{ return; }} {up}"),
                "pop_heap" => format!("let n = {n}; if n < 2 {{ return; }} let n = n - 1; std::ptr::swap(p0, p0.add(n)); let mut i = 0; {down}"),
                _ => format!("let n = {n}; for from in (0..n / 2).rev() {{ let mut i = from; {down} }}"),
            }
        }
        "join" if (n == 2 || n == 3) && ty(n - 1) == "&'static str" && super::keys::own_name(result) == Some("CppJoined") => {
            if n == 3 && list && shown(0, e, &[]).is_some() {
                format!("let mut all = Vec::new(); {} CppJoined(all, p2.to_owned())", walk("all.push((*a).cpp_arg());"))
            } else {
                let (row, of) = match e.strip_prefix("*const [").or_else(|| e.strip_prefix("*mut [")).and_then(|t| t.strip_suffix(']')) { Some(of) => ("**p0", of), None => ("*p0", e.strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')).or_else(|| e.strip_prefix('[').and_then(|t| t.rsplit_once(';')).map(|t| t.0.trim()))?) };
                shown(0, of, &[])?;
                format!("CppJoined(({row}).iter().map(CppShown::cpp_arg).collect(), p1.to_owned())")
            }
        }
        "exchange" if n == 2 && result == e => {
            // `nullptr` may come by itself or by reference.
            let nothing = [ty(1), elem(1)].contains(&"*mut ()");
            let value = if elem(1) == e {
                "(*p1).clone()".to_owned()
            } else if nothing && e.starts_with("*mut ") {
                "std::ptr::null_mut()".to_owned()
            } else if nothing && e.starts_with("*const ") {
                "std::ptr::null()".to_owned()
            } else if nothing && (e.starts_with("Option<") || e.contains("CppShared<") || e.contains("CppUnique<")) {
                "Default::default()".to_owned()
            } else if at(ty(1)).is_some() {
                turned("*p1", elem(1), e)?
            } else {
                turned("p1", ty(1), e)?
            };
            format!("std::ptr::replace(p0, {value})")
        }
        "addressof" | "__addressof" | "launder" | "to_address" if n == 1 && at(result) == Some(e) => back("p0"),
        "abs" | "labs" | "llabs" if n == 1 && ty(0) == result && integer(result) && result.starts_with('i') => "p0.wrapping_abs()".into(),
        "abs" | "fabs" | "fabsf" if math && n == 1 => format!("(p0 as {result}).abs()"),
        "sqrt" | "sqrtf" | "sin" | "sinf" | "cos" | "cosf" | "tan" | "tanf" | "asin" | "acos" | "atan" | "sinh" | "cosh" | "tanh" | "floor" | "floorf" | "ceil" | "ceilf" | "trunc" | "truncf"
        | "round" | "roundf" | "exp" | "expf" | "exp2" | "cbrt" | "log2" | "log10" if math && n == 1 => {
            let plain = if name != "ceil" && name.ends_with('f') { &name[..name.len() - 1] } else { name };
            format!("(p0 as {result}).{plain}()")
        }
        "nearbyint" | "rint" | "nearbyintf" | "rintf" if math && n == 1 => format!("(p0 as {result}).round_ties_even()"),
        "log" | "logf" if math && n == 1 => format!("(p0 as {result}).ln()"),
        "pow" | "powf" if math && n == 2 => format!("(p0 as {result}).powf(p1 as {result})"),
        "fmod" | "fmodf" if math && n == 2 => format!("(p0 as {result}) % (p1 as {result})"),
        "atan2" | "atan2f" | "hypot" | "copysign" if math && n == 2 => format!("(p0 as {result}).{}(p1 as {result})", name.trim_end_matches('f')),
        "fmin" | "fminf" if math && n == 2 => format!("(p0 as {result}).min(p1 as {result})"),
        "fmax" | "fmaxf" if math && n == 2 => format!("(p0 as {result}).max(p1 as {result})"),
        "fma" | "fmaf" if math && n == 3 => format!("(p0 as {result}).mul_add(p1 as {result}, p2 as {result})"),
        "lerp" if math && n == 3 => format!("(p0 as {result}) + (p2 as {result}) * ((p1 as {result}) - (p0 as {result}))"),
        "ldexp" | "ldexpf" if math && n == 2 => format!("((p0 as f64) * 2f64.powi(p1 as i32)) as {result}"),
        "isnan" if n == 1 && ty(0).starts_with('f') => turned("p0.is_nan()", "bool", result)?,
        "isinf" if n == 1 && ty(0).starts_with('f') => turned("p0.is_infinite()", "bool", result)?,
        "isfinite" if n == 1 && ty(0).starts_with('f') => turned("p0.is_finite()", "bool", result)?,
        "signbit" if n == 1 && ty(0).starts_with('f') => turned("p0.is_sign_negative()", "bool", result)?,
        "lround" | "llround" | "lroundf" if n == 1 && ty(0).starts_with('f') && integer(result) => format!("p0.round() as {result}"),
        "lrint" | "llrint" | "lrintf" if n == 1 && ty(0).starts_with('f') && integer(result) => format!("p0.round_ties_even() as {result}"),
        // A copy may not overlap, but nothing is lost by allowing it.
        "memcpy" | "memmove" if n == 3 && integer(ty(2)) && at(ty(0)).is_some() && at(ty(1)).is_some() => format!("std::ptr::copy(p1.cast::<u8>(), p0.cast::<u8>(), p2 as usize); {}", back("p0")),
        "memset" if n == 3 && integer(ty(2)) && integer(ty(1)) && at(ty(0)).is_some() => format!("std::ptr::write_bytes(p0.cast::<u8>(), p1 as u8, p2 as usize); {}", back("p0")),
        "memcmp" if n == 3 && at(ty(0)).is_some() && at(ty(1)).is_some() => "for i in 0..p2 as usize { let (a, b) = (*p0.cast::<u8>().add(i), *p1.cast::<u8>().add(i)); if a != b { return a as i32 - b as i32; } } 0".into(),
        "strlen" if n == 1 && e == "i8" => format!("std::ffi::CStr::from_ptr(p0).to_bytes().len() as {result}"),
        "strcmp" if n == 2 && e == "i8" && elem(1) == "i8" => "std::ffi::CStr::from_ptr(p0).to_bytes().cmp(std::ffi::CStr::from_ptr(p1).to_bytes()) as i32".into(),
        "strncmp" if n == 3 && e == "i8" && elem(1) == "i8" => "for i in 0..p2 as usize { let (a, b) = (*p0.add(i) as u8, *p1.add(i) as u8); if a != b || a == 0 { return a as i32 - b as i32; } } 0".into(),
        "exit" | "_Exit" | "quick_exit" if n == 1 && ty(0) == "i32" => "std::process::exit(p0)".into(),
        "abort" | "terminate" if n == 0 => "std::process::abort()".into(),
        "isdigit" | "isalpha" | "isalnum" | "isxdigit" | "isupper" | "islower" | "ispunct" if n == 1 && integer(ty(0)) => {
            let test = match name { "isdigit" => "is_ascii_digit", "isalpha" => "is_ascii_alphabetic", "isalnum" => "is_ascii_alphanumeric", "isxdigit" => "is_ascii_hexdigit", "isupper" => "is_ascii_uppercase", "islower" => "is_ascii_lowercase", _ => "is_ascii_punctuation" };
            turned(&format!("(p0 as u8).{test}()"), "bool", if result == "bool" { "bool" } else { result })?
        }
        "isspace" if n == 1 && integer(ty(0)) => turned("matches!(p0 as u8, b' ' | 9..=13)", "bool", result)?,
        "tolower" if n == 1 && integer(ty(0)) => format!("(p0 as u8).to_ascii_lowercase() as {result}"),
        "toupper" if n == 1 && integer(ty(0)) => format!("(p0 as u8).to_ascii_uppercase() as {result}"),
        "popcount" if n == 1 && integer(ty(0)) => format!("p0.count_ones() as {result}"),
        "countl_zero" if n == 1 && integer(ty(0)) => format!("p0.leading_zeros() as {result}"),
        "countr_zero" if n == 1 && integer(ty(0)) => format!("p0.trailing_zeros() as {result}"),
        "countl_one" if n == 1 && integer(ty(0)) => format!("p0.leading_ones() as {result}"),
        "countr_one" if n == 1 && integer(ty(0)) => format!("p0.trailing_ones() as {result}"),
        "bit_width" if n == 1 && integer(ty(0)) => format!("(std::mem::size_of_val(&p0) as u32 * 8 - p0.leading_zeros()) as {result}"),
        "has_single_bit" if n == 1 && integer(ty(0)) => "p0.count_ones() == 1".into(),
        "bit_ceil" if n == 1 && ty(0).starts_with('u') => "p0.max(1).next_power_of_two()".into(),
        "rotl" if n == 2 && integer(ty(0)) => "p0.rotate_left(p1.rem_euclid(std::mem::size_of_val(&p0) as i32 * 8) as u32)".into(),
        "rotr" if n == 2 && integer(ty(0)) => "p0.rotate_right(p1.rem_euclid(std::mem::size_of_val(&p0) as i32 * 8) as u32)".into(),
        "byteswap" | "_byteswap_ushort" | "_byteswap_ulong" | "_byteswap_uint64" | "__builtin_bswap16" | "__builtin_bswap32" | "__builtin_bswap64" if n == 1 && ty(0) == result && integer(result) => "p0.swap_bytes()".into(),
        "htons" | "ntohs" | "htonl" | "ntohl" if n == 1 && ty(0) == result && integer(result) => "p0.to_be()".into(),
        "bit_cast" if n == 1 && !e.is_empty() => format!("const {{ assert!(std::mem::size_of::<{e}>() == std::mem::size_of::<{result}>()) }}; std::ptr::read_unaligned(p0.cast::<{result}>())"),
        _ if let Some(done) = timed(name, whole, given, result) => done,
        _ if let Some(done) = super::ranges::free(name, given, result) => done,
        _ if let Some(done) = super::wide::free(name, given, result) => done,
        _ if let Some(done) = super::streams::free(name, says, given, result) => done,
        "make_format_args" => format!("CppArgs(vec![{}])", (0..n).map(|i| shown(i, ty(i), says)).collect::<Option<Vec<_>>>()?.join(", ")),
        "format" if n > 0 && result == "String" && ty(0) == "&'static str" => format!("cpp_format(p0, &CppArgs(vec![{}]))", (1..n).map(|i| shown(i, ty(i), says)).collect::<Option<Vec<_>>>()?.join(", ")),
        "vformat" if n == 2 && ty(0) == "&'static str" && ty(1).ends_with("::CppArgs") && result == "String" => "cpp_format(p0, &p1)".into(),
        // Only says that the pattern is made while the program runs.
        "runtime" if n == 1 && ty(0) == result => "p0".into(),
        "ptr" if n == 1 && result == "*const ()" && at(ty(0)).is_some() => "p0.cast()".into(),
        "to_string" if n == 1 && integer(ty(0)) => "p0.to_string()".into(),
        "to_string" if n == 1 && matches!(ty(0), "f32" | "f64") => "format!(\"{p0:.6}\")".into(),

        "stoi" | "stol" | "stoll" | "stoul" | "stoull" if n == 3 && integer(result) && letters(0).is_some() => format!("cpp_read({}, p1, p2, {result}::MIN as i128, {result}::MAX as i128) as {result}", letters(0)?),
        "stof" | "stod" if n == 2 && letters(0).is_some() => format!("let (v, n) = cpp_real_in({}); assert!(n > 0, \"std::invalid_argument\"); if !p1.is_null() {{ *p1 = n as u64; }} v as {result}", letters(0)?),
        "strtol" | "strtoll" | "strtoul" | "strtoull" if n == 3 && integer(result) => format!("cpp_strto(p0, p1, p2, {result}::MIN as i128, {result}::MAX as i128) as {result}"),
        "strtof" | "strtod" | "atof" if number(result) => format!("let (v, n) = cpp_real_in(std::ffi::CStr::from_ptr(p0).to_bytes()); {} v as {result}", if n == 2 { "if !p1.is_null() { *p1 = p0.add(n).cast_mut(); }" } else { "_ = n;" }),
        "atoi" | "atol" | "atoll" if n == 1 && integer(result) => format!("cpp_number(std::ffi::CStr::from_ptr(p0).to_bytes(), 10).0 as {result}"),
        "sscanf" | "sscanf_s" if n >= 2 && (2..n).all(|i| at(ty(i)).is_some_and(|t| t != "_")) => format!("cpp_scan(p0, p1, &[{}])", (2..n).map(|i| format!("(p{i}.cast::<u8>(), std::mem::size_of::<{}>())", elem(i))).collect::<Vec<_>>().join(", ")),
        "strncpy" if n == 3 && e == "i8" => "let mut end = false; for i in 0..p2 as usize { if !end { *p0.add(i) = *p1.add(i); end = *p1.add(i) == 0; } else { *p0.add(i) = 0; } } p0".into(),
        "strcpy" if n == 2 && e == "i8" => "std::ptr::copy(p1, p0, std::ffi::CStr::from_ptr(p1).to_bytes().len() + 1); p0".into(),
        "strcat" if n == 2 && e == "i8" => "std::ptr::copy(p1, p0.add(std::ffi::CStr::from_ptr(p0).to_bytes().len()), std::ffi::CStr::from_ptr(p1).to_bytes().len() + 1); p0".into(),
        "strcpy_s" if n == 3 && e == "i8" && elem(2) == "i8" => "let n = std::ffi::CStr::from_ptr(p2).to_bytes().len() + 1; if n as u64 > p1 as u64 { *p0 = 0; return 34; } std::ptr::copy(p2, p0, n); 0".into(),
        "strchr" | "strrchr" if n == 2 && e == "i8" => format!("let all = std::ffi::CStr::from_ptr(p0).to_bytes_with_nul(); all.iter().{}(|b| *b == p1 as u8).map_or(std::ptr::null_mut(), |i| p0.add(i) as {result})", if name == "strchr" { "position" } else { "rposition" }).replace("p0.add(i) as", "p0.add(i).cast_mut() as").replace("p0.add(i).cast_mut()", if ty(0).starts_with("*const") { "p0.add(i).cast_mut()" } else { "p0.add(i)" }),
        "strstr" if n == 2 && e == "i8" => format!("let (all, part) = (std::ffi::CStr::from_ptr(p0).to_bytes(), std::ffi::CStr::from_ptr(p1).to_bytes()); (0..=all.len()).find(|i| all[*i..].starts_with(part)).map_or(std::ptr::null_mut::<i8>() as {result}, |i| p0.add(i) as {result})"),
        "clock" if n == 0 && integer(result) => format!("(cpp_steady::<i64, 1, 1000>().0.0 - 1000) as {result}"),
        "timeGetTime" | "GetTickCount" | "GetTickCount64" if n == 0 && integer(result) => format!("cpp_steady::<i64, 1, 1000>().0.0 as {result}"),
        "time" if n == 1 && result == "i64" => "let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64); if !p0.is_null() { *p0 = now; } now".into(),
        "localtime" | "gmtime" if n == 1 && date(result) => format!("cpp_date_of(p0, {})", name == "localtime"),
        "localtime_s" | "gmtime_s" if n == 2 && date(ty(0)) => format!("if cpp_date(p1, p0, {}) {{ 0 }} else {{ 22 }}", name == "localtime_s"),
        "localtime_r" | "gmtime_r" if n == 2 && date(ty(1)) => format!("if cpp_date(p0, p1, {}) {{ p1 }} else {{ std::ptr::null_mut() }}", name == "localtime_r"),
        "mktime" if n == 1 && date(ty(0)) => "cpp_time_of(p0)".into(),
        "strftime" if n == 4 && date(ty(3)) => "cpp_date_text(p0, p1 as u64, p2, p3)".into(),
        "ref" | "cref" if n == 1 && super::keys::own_name(result) == Some("CppRef") => if at(ty(0)).is_some_and(|t| t.contains("CppRef<")) { "*p0".into() } else { "CppRef(p0 as *mut _)".into() },
        "back_inserter" if n == 1 && super::keys::own_name(result) == Some("CppPush") => "CppPush(p0)".into(),
        "copy" | "move" if n == 3 && two && let Some(of) = pushed(ty(2)) => format!("{} p2", walk(&push("p2", of, &if of.starts_with("Vec<") { turned("*a", e, &of[4..of.len() - 1])? } else { "*a as u8".into() }))),
        "format_to" if n >= 2 && result == ty(0) && pushed(ty(0)) == Some("String") && ty(1) == "&'static str" => format!("let more = cpp_format(p1, &CppArgs(vec![{}])); (*p0.0).push_str(&more); p0", (2..n).map(|i| shown(i, ty(i), says)).collect::<Option<Vec<_>>>()?.join(", ")),
        "transform" if n == 4 && two && at(ty(2)).is_some() => {
            let (from, to) = (called("p3", ty(3), &passed(ty(3), 0, "a", e)?)?, elem(2));
            format!("let mut to = p2; {} to", walk(&format!("*to = {}; to = to.wrapping_add(1);", given_back(&from, &gives(ty(3))?, to)?)))
        }
        "transform" if n == 4 && two && let Some(of) = pushed(ty(2)).and_then(|t| t.strip_prefix("Vec<")).and_then(|t| t.strip_suffix('>')) => {
            format!("{} p2", walk(&format!("let v = {}; (*p2.0).push(v);", given_back(&called("p3", ty(3), &passed(ty(3), 0, "a", e)?)?, &gives(ty(3))?, of)?)))
        }
        "transform" if n == 5 && two && at(ty(2)).is_some() && at(ty(3)).is_some() => {
            let from = if whole.contains("bit_xor") && integer(e) && elem(2) == e { "*a ^ *b".to_owned() } else { called("p4", ty(4), &format!("{}, {}", passed(ty(4), 0, "a", e)?, passed(ty(4), 1, "b", elem(2))?))? };
            let of = if from == "*a ^ *b" { e.to_owned() } else { gives(ty(4))? };
            format!("let (mut b, mut to) = (p2, p3); {} to", walk(&format!("*to = {}; b = b.wrapping_add(1); to = to.wrapping_add(1);", if from == "*a ^ *b" { from.clone() } else { given_back(&from, &of, elem(3))? })))
        }
        "generate" if n == 3 && two => format!("{}", walk(&format!("*a = {};", given_back(&called("p2", ty(2), "")?, &gives(ty(2))?, e)?))),
        "remove" | "remove_if" if n == 3 && two && ty(0) == ty(1) => {
            let test = if name == "remove" { if !ordered(e) || elem(2) != e { return None } "*a == v".to_owned() } else { holds("p2", ty(2), &passed(ty(2), 0, "a", e)?)? };
            let (there, next) = if far { ("to.get()", "to.next()") } else { ("to", "to.wrapping_add(1)") };
            format!("{}let mut to = p0; {} to", if name == "remove" { "let v = (*p2).clone(); " } else { "" }, walk(&format!("if !({test}) {{ if to != i {{ std::ptr::swap({there}, a); }} to = {next}; }}")))
        }
        "unique" if (n == 2 && ordered(e) || n == 3) && list && ty(0) == ty(1) => {
            let same = if n == 2 { "*last == *a".to_owned() } else { holds("p2", ty(2), &format!("{}, {}", passed(ty(2), 0, "last", e)?, passed(ty(2), 1, "a", e)?))? };
            format!("let mut to = p0; {} to", walk(&format!("let last = to.wrapping_sub(1); if to == p0 || !({same}) {{ if to != i {{ std::ptr::swap(to, a); }} to = to.wrapping_add(1); }}")))
        }
        "binary_search" if n == 3 && list && ordered(e) && elem(2) == e => format!("let all = std::slice::from_raw_parts(p0, {end_as_first}.offset_from(p0) as usize); all.get(all.partition_point(|v| *v < *p2)).is_some_and(|v| !(*p2 < *v))"),
        "mismatch" if n == 3 && list && ordered(e) && ty(2) == ty(0) && result == format!("({}, {})", ty(0), ty(2)) => format!("let mut b = p2; {} (i, b)", walk("if *a != *b { break; } b = b.wrapping_add(1);")),
        "copy" | "move" if n == 3 && two && at(ty(2)).is_some() => {
            let to = elem(2);
            format!("let mut to = p2; {} to", walk(&format!("*to = {}; to = to.wrapping_add(1);", turned("*a", e, to)?)))
        }
        "copy_n" if n == 3 && integer(ty(1)) => format!("for i in 0..p1 as usize {{ *p2.add(i) = {}; }} p2.add(p1 as usize)", turned("*p0.add(i)", e, elem(2))?),
        "copy_backward" if n == 3 && list => format!("let (mut from, mut to) = ({end_as_first}, p2); while from != p0 {{ from = from.wrapping_sub(1); to = to.wrapping_sub(1); *to = {}; }} to", turned("*from", e, elem(2))?),
        "fill" if n == 3 && two => format!("{} ", walk(&format!("*a = {};", turned("*p2", elem(2), e)?))),
        "fill_n" if n == 3 && integer(ty(1)) => format!("for i in 0..p1 as usize {{ *p0.add(i) = {}; }} p0.add(p1 as usize)", turned("*p2", elem(2), e)?),
        "iota" if n == 3 && two && integer(e) => format!("let mut v = {}; {}", turned("p2", ty(2), e)?, walk("*a = v; v = v.wrapping_add(1);")),
        "find" if n == 3 && two && integer(e) && integer(elem(2)) && elem(2) != e => format!("{} i", walk("if *a as i128 == *p2 as i128 { break; }")),
        "find" if n == 3 && two && same(e) && elem(2) == e => format!("{} i", walk("if *a == *p2 { break; }")),
        "count" if n == 3 && two && same(e) && elem(2) == e => format!("let mut n = 0; {} n", walk("if *a == *p2 { n += 1; }")),
        "find_if" | "find_if_not" if n == 3 && two => format!("{} i", walk(&format!("if {}({}) {{ break; }}", if name == "find_if" { "" } else { "!" }, holds("p2", ty(2), &passed(ty(2), 0, "a", e)?)?))),
        "count_if" if n == 3 && two => format!("let mut n = 0; {} n", walk(&format!("if {} {{ n += 1; }}", holds("p2", ty(2), &passed(ty(2), 0, "a", e)?)?))),
        "any_of" | "all_of" | "none_of" if n == 3 && two => format!("{} {}", walk(&format!("if {}({}) {{ return {}; }}", if name == "all_of" { "!" } else { "" }, holds("p2", ty(2), &passed(ty(2), 0, "a", e)?)?, name == "any_of")), name != "any_of"),
        "for_each" if n == 3 && two => format!("{}{}", walk(&format!("{};", called("p2", ty(2), &passed(ty(2), 0, "a", e)?)?)), if result == "()" { "" } else { " p2" }),
        "collection_load_impl" if n == 4 && super::keys::own_name(at(ty(0)).unwrap_or("")) == Some("CppLoader") && elem(1).starts_with("Vec<") => "let all = &mut *p1; all.clear(); all.resize_with(p2 as usize, Default::default); for one in all.iter_mut() { cpp_load(p0, &raw const *one); }".into(),
        "hardware_concurrency" if n == 0 => format!("std::thread::available_parallelism().map_or(0, |n| n.get()) as {result}"),
        "accumulate" if n == 3 && two && number(ty(2)) && number(e) => {
            let sum = if integer(ty(2)) && integer(e) { format!("v.wrapping_add(*a as {})", ty(2)) } else { format!("((v as f64) + (*a as f64)) as {}", ty(2)) };
            format!("let mut v = p2; {} v", walk(&format!("v = {sum};")))
        }
        "equal" if n == 3 && two && at(ty(2)).is_some() && ordered(e) && elem(2) == e => format!("let mut b = p2; {} true", walk("if *a != *b { return false; } b = b.wrapping_add(1);")),
        "equal" if n == 3 && two && super::keys::place(ty(2)).is_some() && ordered(e) && elem(2) == e => format!("let mut b = p2; {} true", walk("if *a != *b.get() { return false; } b = b.next();")),
        "reverse" if n == 2 && list => format!("std::slice::from_raw_parts_mut(p0, {end_as_first}.offset_from(p0) as usize).reverse();"),
        "rotate" if n == 3 && list => "let n = p2.offset_from(p0) as usize; let at = p1.offset_from(p0) as usize; std::slice::from_raw_parts_mut(p0, n).rotate_left(at); p0.add(n - at)".into(),
        "sort" | "stable_sort" if n == 2 && list && ordered(e) => format!("std::slice::from_raw_parts_mut(p0, {end_as_first}.offset_from(p0) as usize).sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));"),
        "sort" | "stable_sort" if n == 3 && list => {
            let less = |a: &str, b: &str| Some(called("p2", ty(2), &format!("{}, {}", passed(ty(2), 0, a, e)?, passed(ty(2), 1, b, e)?))?);
            let (x, y) = (format!("(&raw const *a).cast_mut()"), format!("(&raw const *b).cast_mut()"));
            format!("std::slice::from_raw_parts_mut(p0, {end_as_first}.offset_from(p0) as usize).sort_by(|a, b| if {} {{ std::cmp::Ordering::Less }} else if {} {{ std::cmp::Ordering::Greater }} else {{ std::cmp::Ordering::Equal }});", less(&x, &y)?, less(&y, &x)?)
        }
        "max_element" | "min_element" if n == 2 && two && ordered(e) => {
            let best = if far { "best.get()" } else { "best" };
            format!("let mut best = p0; {} best", walk(&if name == "max_element" { format!("if *{best} < *a {{ best = i; }}") } else { format!("if *a < *{best} {{ best = i; }}") }))
        }
        // A test that takes the element and the value, in this order or the other one.
        "lower_bound" | "upper_bound" if n == 4 && list && !elem(2).is_empty() => {
            let lower = name == "lower_bound";
            let (x, v) = (passed(ty(3), usize::from(!lower), "a", e)?, passed(ty(3), usize::from(lower), "p2", elem(2))?);
            let test = holds("p3", ty(3), &if lower { format!("{x}, {v}") } else { format!("{v}, {x}") })?;
            format!("p0.add(std::slice::from_raw_parts(p0, {end_as_first}.offset_from(p0) as usize).partition_point(|a| {{ let a = &raw const *a; {}{test} }}))", if lower { "" } else { "!" })
        }
        "lower_bound" if n == 3 && list && ordered(e) && elem(2) == e => format!("p0.add(std::slice::from_raw_parts(p0, {end_as_first}.offset_from(p0) as usize).partition_point(|v| *v < *p2))"),
        "upper_bound" if n == 3 && list && ordered(e) && elem(2) == e => format!("p0.add(std::slice::from_raw_parts(p0, {end_as_first}.offset_from(p0) as usize).partition_point(|v| *v <= *p2))"),
        "distance" if n == 2 && far => format!("p0.until(p1) as {result}"),
        "next" if n <= 2 && far && (n == 1 || integer(ty(1))) => if n == 1 { "p0.next()".into() } else { "p0.by(p1 as i64)".into() },
        "prev" if n <= 2 && far && (n == 1 || integer(ty(1))) => if n == 1 { "p0.prev()".into() } else { "p0.by(-(p1 as i64))".into() },
        "advance" if n == 2 && super::keys::place(e).is_some() && integer(ty(1)) => "*p0 = (*p0).by(p1 as i64);".into(),
        "operator==" | "operator!=" if n == 2 && e == elem(1) && at(ty(0)).is_some() && (super::keys::place(e).is_some() || ordered(e)) => format!("*p0 {} *p1", &name[8..]),
        "operator<" | "operator>" | "operator<=" | "operator>=" if n == 2 && e == elem(1) && at(ty(0)).is_some() && (ordered(e) || e.contains("CppDequeAt<")) => format!("*p0 {} *p1", &name[8..]),
        "operator-" if n == 2 && e == elem(1) && e.contains("CppDequeAt<") => "(*p1).until(*p0)".into(),
        "erase" if n == 2 && e.starts_with("Vec<") => { // `std::erase(list, value)`
            let of = &e[4..e.len() - 1];
            if !ordered(of) || elem(1) != of { return None }
            format!("let v = (*p1).clone(); let n = (*p0).len(); (*p0).retain(|x| *x != v); (n - (*p0).len()) as {result}")
        }
        "erase_if" if n == 2 && e.starts_with("Vec<") => {
            let of = &e[4..e.len() - 1];
            format!("let n = (*p0).len(); (*p0).retain_mut(|x| {{ let x = &raw mut *x; !({}) }}); (n - (*p0).len()) as {result}", holds("p1", ty(1), &passed(ty(1), 0, "x", of)?)?)
        }
        "erase_if" if n == 2 && let Some((_, args)) = super::keys::kind(e) => {
            let of = if e.contains("Map<") { format!("({}, {})", args[0], args.get(1)?) } else { args[0].to_owned() };
            format!("(*p0).erase_if(|x| {}) as {result}", called("p1", ty(1), &passed(ty(1), 0, "x", &of)?)?)
        }
        "distance" if n == 2 && list => format!("{end_as_first}.offset_from(p0) as {result}"),
        "next" if n <= 2 && at(ty(0)).is_some() && (n == 1 || integer(ty(1))) => back(if n == 1 { "p0.wrapping_add(1)" } else { "p0.wrapping_offset(p1 as isize)" }),
        "prev" if n <= 2 && at(ty(0)).is_some() && (n == 1 || integer(ty(1))) => back(if n == 1 { "p0.wrapping_sub(1)" } else { "p0.wrapping_offset(-(p1 as isize))" }),
        "advance" if n == 2 && at(e).is_some() && integer(ty(1)) => "*p0 = (*p0).wrapping_offset(p1 as isize);".into(),
        _ => return None,
    };
    Some(body)
}

/// A parameter as a value of the type `to`.
fn into(i: usize, from: &str, to: &str) -> Option<String> {
    let p = format!("p{i}");
    let own = from.trim_start_matches('&');
    if own == to {
        return Some(if from.starts_with('&') || at(from).is_some() && at(from) == Some(to) { format!("(*{p}).clone()") } else { p });
    }
    if at(from) == Some(to) {
        return Some(format!("(*{p}).clone()"));
    }
    if let Some(value) = turned(&if from.starts_with('&') { format!("*{p}") } else { p.clone() }, own, to) {
        return Some(value);
    }
    if to == "String" {
        return match from {
            "&'static str" => Some(format!("{p}.to_string()")),
            "*const i8" | "*mut i8" => Some(format!("String::from_utf8_unchecked(std::ffi::CStr::from_ptr({p}).to_bytes().to_vec())")),
            _ => None,
        };
    }
    let inner = |t: &str, name: &str| t.split_once(name).and_then(|(way, of)| (way.ends_with("::")).then(|| of.to_owned()));
    if let (Some(a), Some(b)) = (inner(own, "CppUnique<"), inner(to, "CppShared<")) && a == b && !from.starts_with('&') {
        return Some(format!("{p}.shared()"));
    }
    // `nullptr`
    if own == "*mut ()" && (to.starts_with('*') || to.starts_with("Option<") || super::types::smart(to).is_some()) {
        return Some(super::types::default_value_for(to));
    }
    to.strip_prefix("Option<").and_then(|t| t.strip_suffix('>')).filter(|t| !t.starts_with("fn(") && !t.starts_with("std::sync::Arc<")).and_then(|of| into(i, from, of)).map(|v| format!("Some({v})"))
}

/// The methods of the containers in `holds.rs`.
fn held(kind: &str, args: &[&str], name: &str, given: &[String], result: &str) -> Option<String> {
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    let maps = kind.ends_with("Map");
    let place = |i: usize| super::keys::place(ty(i).trim_start_matches('&')).is_some();
    let key = *args.first()?;
    let all = if maps { format!("({key}, {})", args.get(1)?) } else { key.to_owned() };
    // A key that is only looked at.
    let look = |i: usize| Some(if ty(i) == format!("&{key}") { format!("p{i}") } else if at(ty(i)) == Some(key) { format!("&*p{i}") } else { format!("&{}", into(i, ty(i), key)?) });
    let back = |value: String| if result == "()" { format!("{value};") } else if result.starts_with('*') { format!("{value} as {result}") } else { value };
    let simple = |call: &str| Some(back(format!("(*p0).{call}")));
    match name {
        "begin" | "cbegin" if n == 1 && kind != "CppHeap" => return simple("begin()"),
        "end" | "cend" if n == 1 && kind != "CppHeap" => return simple("end()"),
        "size" | "empty" if n == 1 => return simple(&format!("{name}()")),
        "clear" if n == 1 => return simple("clear()"),
        "swap" if n == 2 => return Some(format!("std::ptr::swap(p0, (&raw const *p1).cast_mut());")).filter(|_| ty(1).trim_start_matches('&') == at(ty(0)).unwrap_or("") || ty(1) == ty(0)),
        _ => {}
    }
    if kind == "CppHeap" {
        return match name {
            "push" | "emplace" if n == 2 => Some(format!("(*p0).push({});", into(1, ty(1), key)?)),
            "top" | "pop" if n == 1 => simple(&format!("{name}()")),
            _ => None,
        };
    }
    let same_places = |a: usize, b: usize| ty(a) == ty(b) && (super::keys::place(ty(a)).is_some() || at(ty(a)).is_some());
    if kind == "CppList" {
        let from = |i: usize| format!("(&raw const *p{i}).cast_mut()");
        return Some(match name {
            "push_back" | "push_front" | "emplace_back" | "emplace_front" if n == 2 => back(format!("(*p0).{}({})", name.replace("emplace", "push"), into(1, ty(1), key)?)),
            "emplace_back" | "emplace_front" if n == 1 => back(format!("(*p0).{}({})", name.replace("emplace", "push"), super::types::default_value_for(key))),
            "front" | "back" | "pop_back" | "pop_front" if n == 1 => return simple(&format!("{name}()")),
            "insert" | "emplace" if n == 3 && place(1) => format!("(*p0).insert(p1, {})", into(2, ty(2), key)?),
            "insert" if n == 4 && place(1) && same_places(2, 3) => "let mut first = p1; for v in cpp_between(p2, p3).collect::<Vec<_>>() { let new = (*p0).insert(p1, v); if first == p1 { first = new; } } first".into(),
            "erase" if n == 2 && place(1) => "(*p0).erase(p1)".into(),
            "erase" if n == 3 && place(1) && place(2) => "(*p0).erase_until(p1, p2)".into(),
            "remove" if n == 2 && ordered(key) => { let v = into(1, ty(1), key)?; back(format!("{{ let v = {v}; (*p0).remove_if(|x| *x == v) }}")) }
            "remove_if" if n == 2 => back(format!("(*p0).remove_if(|x| {})", called("p1", ty(1), &passed(ty(1), 0, "x", key)?)?)),
            "splice" if place(1) && ty(2).trim_start_matches('&').ends_with(&format!("CppList<{key}>")) => {
                let (first, end) = match n { 3 => ("(*from).begin()", "(*from).end()"), 4 => ("p3", "p3.next()"), 5 => ("p3", "p4"), _ => return None };
                format!("let from = {}; let (first, end) = ({first}, {end}); CppList::splice(p1, p0, from, first, end);", from(2))
            }
            _ => return None,
        });
    }
    // What `insert` and `emplace` give: the place and if it is new, or only the place.
    let put = |call: String| if result == "()" { format!("{call};") } else if result.starts_with('(') { call } else { format!("{call}.0") };
    let pair = |i: usize| -> Option<String> {
        if let Some(whole) = into(i, ty(i), &all) {
            return Some(whole);
        }
        // Another pair, whose parts become the key and the value.
        let parts = super::types::parts(ty(i).trim_start_matches('&'))?;
        let [a, b] = parts.as_slice() else { return None };
        if !maps { return None }
        let (a, b) = (into(0, a, key)?.replace("p0", "q0"), into(1, b, args[1])?.replace("p1", "q1"));
        Some(format!("{{ let (q0, q1) = p{i}{}; ({a}, {b}) }}", if ty(i).starts_with('&') { ".clone()" } else { "" }))
    };
    let nothing = || super::types::default_value_for(args.get(1).copied().unwrap_or(key));
    Some(match name {
        "find" | "count" | "lower_bound" | "upper_bound" | "equal_range" if n == 2 => format!("(*p0).{name}({})", look(1)?),
        "contains" if n == 2 => format!("(*p0).count({}) > 0", look(1)?),
        "operator[]" if n == 2 && maps => back(format!("(*p0).slot({}, || {})", into(1, ty(1), key)?, nothing())),
        "at" if n == 2 && maps => back(format!("(*p0).at({})", look(1)?)),
        "insert" | "emplace" if n == 2 => put(format!("(*p0).put({})", pair(1)?)),
        "insert" if n == 3 && same_places(1, 2) => format!("for v in cpp_between(p1, p2).collect::<Vec<_>>() {{ (*p0).put({}); }}", if at(ty(1)).or_else(|| super::keys::place(ty(1))) == Some(all.as_str()) { "v" } else { return None }),
        "insert" | "emplace_hint" if n == 3 && place(1) => put(format!("(*p0).put({})", pair(2)?)),
        "emplace" if n == 3 && maps => put(format!("(*p0).put(({}, {}))", into(1, ty(1), key)?, into(2, ty(2), args[1])?)),
        "emplace_hint" if n == 4 && maps && place(1) => put(format!("(*p0).put(({}, {}))", into(2, ty(2), key)?, into(3, ty(3), args[1])?)),
        "try_emplace" if n == 2 && maps => put(format!("(*p0).try_put({}, || {})", into(1, ty(1), key)?, nothing())),
        "try_emplace" if n == 3 && maps => put(format!("(*p0).try_put({}, || {})", into(1, ty(1), key)?, into(2, ty(2), args[1])?)),
        "insert_or_assign" if n == 3 && maps => put(format!("(*p0).put_over({}, {})", into(1, ty(1), key)?, into(2, ty(2), args[1])?)),
        "erase" if n == 2 && place(1) => back("(*p0).erase(p1)".into()),
        "erase" if n == 3 && place(1) && place(2) => back("(*p0).erase_until(p1, p2)".into()),
        "erase" if n == 2 => back(format!("(*p0).erase_key({})", look(1)?)),
        "reserve" | "rehash" | "max_load_factor" if n == 2 && result == "()" => String::new(),
        _ => return None,
    })
}

/// `std::deque` and `std::queue`.
fn row(elem: &str, name: &str, given: &[String], result: &str) -> Option<String> {
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    let place = |i: usize| super::keys::place(ty(i)).is_some();
    let there = |at: &str| if result == "()" { String::new() } else { format!("(&raw mut (*p0)[{at}]) as {result}") };
    let end = |name: &str| if name.ends_with("front") { "0" } else { "(*p0).len() - 1" };
    Some(match name {
        "begin" | "cbegin" if n == 1 => "CppDequeAt::new(p0, 0)".into(),
        "end" | "cend" if n == 1 => "CppDequeAt::new(p0, (*p0).len())".into(),
        "size" if n == 1 => format!("(*p0).len() as {result}"),
        "empty" if n == 1 => "(*p0).is_empty()".into(),
        "clear" if n == 1 => "(*p0).clear();".into(),
        "push_back" | "emplace_back" | "push_front" | "emplace_front" | "push" | "emplace" if n == 2 => {
            let front = name.ends_with("front");
            format!("let v = {}; (*p0).push_{}(v); {}", into(1, ty(1), elem)?, if front { "front" } else { "back" }, there(end(name)))
        }
        "emplace_back" | "emplace_front" if n == 1 => format!("(*p0).{}({}); {}", name.replace("emplace", "push"), super::types::default_value_for(elem), there(end(name))),
        "pop_front" | "pop" if n == 1 => "(*p0).pop_front();".into(),
        "pop_back" if n == 1 => "(*p0).pop_back();".into(),
        "front" | "back" if n == 1 => there(end(name)),
        "operator[]" | "at" if n == 2 && integer(ty(1)) => there("p1 as usize"),
        "erase" if n == 2 && place(1) => "(*p0).remove(p1.index()); p1".into(),
        "erase" if n == 3 && place(1) && place(2) => "(*p0).drain(p1.index()..p2.index()); p1".into(),
        "insert" | "emplace" if n == 3 && place(1) => format!("let v = {}; (*p0).insert(p1.index(), v); p1", into(2, ty(2), elem)?),
        "insert" if n == 4 && place(1) && ty(2) == ty(3) && at(ty(2)).or_else(|| super::keys::place(ty(2))).is_some() => {
            let of = at(ty(2)).or_else(|| super::keys::place(ty(2)))?;
            format!("let more: Vec<{elem}> = cpp_between(p2, p3).map(|v| {}).collect(); for (i, v) in more.into_iter().enumerate() {{ (*p0).insert(p1.index() + i, v); }} p1", if of == elem { "v".into() } else { turned("v", of, elem)? })
        }
        "resize" if n == 2 && integer(ty(1)) => format!("(*p0).resize_with(p1 as usize, || {});", super::types::default_value_for(elem)),
        "swap" if n == 2 && ty(1).trim_start_matches('&') == at(ty(0)).unwrap_or("") => "std::ptr::swap(p0, (&raw const *p1).cast_mut());".into(),
        _ => return None,
    })
}

/// The body of a method. `p0` is a pointer to the object, or the text itself when that is a `string_view`.
pub fn method(owner: &str, name: &str, given: &[String], result: &str) -> Option<String> {
    usual_method(owner, name, given, result).or_else(|| super::rest::method(owner, name, given, result))
}

fn usual_method(owner: &str, name: &str, given: &[String], result: &str) -> Option<String> {
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    if let Some(done) = super::keys::cipher_method(owner, name, given, result).or_else(|| super::ranges::method(owner, name, given, result)).or_else(|| super::wide::method(owner, name, given, result)).or_else(|| super::streams::method(owner, name, given, result)) {
        return Some(done);
    }
    if let Some(of) = owner.strip_prefix("Option<").and_then(|t| t.strip_suffix('>')) && name == "emplace" && n <= 2 {
        let value = if n == 1 { super::types::default_value_for(of) } else { turned("p1", ty(1).trim_start_matches('&'), of).map(|v| if ty(1) == of { "p1".into() } else { v })? };
        return Some(format!("*p0 = Some({value}); {}", if result == "()" { "" } else { "&raw mut *(*p0).as_mut().unwrap()" }));
    }
    if owner.starts_with("Option<") && name == "get" && n == 1 && result.starts_with('*') {
        return Some(format!("(*(p0 as *mut {owner})).as_mut().unwrap() as *mut _ as {result}"));
    }
    if owner == "String" || owner == "&'static str" {
        let own = owner == "String";
        // Letters of a parameter, whatever kind of text it is.
        let letters = |i: usize| Some(match ty(i) {
            "String" | "&'static str" | "&String" => format!("p{i}.as_bytes()"),
            "*const String" | "*mut String" | "*const &'static str" | "*mut &'static str" => format!("(*p{i}).as_bytes()"),
            "*const i8" | "*mut i8" => format!("std::ffi::CStr::from_ptr(p{i}).to_bytes()"),
            "i8" => format!("&[p{i} as u8]"),
            _ => return None,
        });
        let me = "(*p0).as_bytes()";
        let text = |bytes: &str| if result == "String" { format!("String::from_utf8_unchecked(({bytes}).to_vec())") } else { format!("&*(std::str::from_utf8_unchecked({bytes}) as *const str)") };
        let place = |found: &str, from: &str| format!("({found}).map_or(u64::MAX, |i| (i{from}) as u64)");
        return Some(match name {
            "operator+=" | "append" if own && n == 2 => format!("let more = ({}).to_vec(); (*p0).as_mut_vec().extend(more); {}", letters(1)?, if result == "()" { "" } else { "p0" }),
            "append" if own && n == 3 && integer(ty(1)) && ty(2) == "i8" => "(*p0).as_mut_vec().extend(std::iter::repeat_n(p2 as u8, p1 as usize)); p0".into(),
            "append" if own && n == 3 && ty(1).ends_with(" i8") && integer(ty(2)) => "let more = std::slice::from_raw_parts(p1.cast::<u8>(), p2 as usize).to_vec(); (*p0).as_mut_vec().extend(more); p0".into(),
            _ if name.starts_with("operator basic_string_view") && n == 1 => if own { "cpp_view(&*p0)".into() } else { text(me) },
            "substr" if n <= 3 && (1..n).all(|i| integer(ty(i))) => text(&format!("{{ let all = {me}; let from = {}; assert!(from <= all.len(), \"std::out_of_range\"); &all[from..from + (all.len() - from).min({})] }}", if n > 1 { "p1 as usize" } else { "0" }, if n > 2 { "p2 as usize" } else { "usize::MAX" })),
            "size" | "length" if n == 1 => format!("(*p0).len() as {result}"),
            "empty" if n == 1 => "(*p0).is_empty()".into(),
            "find" if (n == 2 || n == 3 && integer(ty(2))) => {
                let from = if n == 3 { "p2 as usize" } else { "0" };
                format!("let (all, what, from) = ({me}, {}, {from}); if from > all.len() {{ return u64::MAX; }} if what.is_empty() {{ return from as u64; }} {}", letters(1)?, place("all[from..].windows(what.len()).position(|w| w == what)", " + from"))
            }
            "rfind" if (n == 2 || n == 3 && integer(ty(2))) => {
                let to = if n == 3 { "p2 as usize" } else { "usize::MAX" };
                format!("let (all, what) = ({me}, {}); if what.len() > all.len() {{ return u64::MAX; }} let last = (all.len() - what.len()).min({to}); {}", letters(1)?, place("(0..=last).rev().find(|i| all[*i..].starts_with(what))", ""))
            }
            "find_first_of" | "find_first_not_of" if (n == 2 || n == 3 && integer(ty(2))) => format!("let (all, what, from) = ({me}, {}, {}); {}", letters(1)?, if n == 3 { "p2 as usize" } else { "0" },
                place(&format!("(from..all.len()).find(|i| {}what.contains(&all[*i]))", if name.contains("not") { "!" } else { "" }), "")),
            "find_last_of" | "find_last_not_of" if (n == 2 || n == 3 && integer(ty(2))) => format!("let (all, what) = ({me}, {}); let to = all.len().min({}); {}", letters(1)?, if n == 3 { "(p2 as usize).saturating_add(1)" } else { "usize::MAX" },
                place(&format!("(0..to).rev().find(|i| {}what.contains(&all[*i]))", if name.contains("not") { "!" } else { "" }), "")),
            "starts_with" if n == 2 => format!("{me}.starts_with({})", letters(1)?),
            "ends_with" if n == 2 => format!("{me}.ends_with({})", letters(1)?),
            "contains" if n == 2 => format!("let what = {}; what.is_empty() || {me}.windows(what.len()).any(|w| w == what)", letters(1)?),
            "compare" if n == 2 => format!("{me}.cmp({}) as i32", letters(1)?),
            "push_back" if own && n == 2 && ty(1) == "i8" => "(*p0).as_mut_vec().push(p1 as u8);".into(),
            "pop_back" if own && n == 1 => "(*p0).as_mut_vec().pop();".into(),
            "resize" if own && (n == 2 || n == 3 && ty(2) == "i8") => format!("(*p0).as_mut_vec().resize(p1 as usize, {});", if n == 3 { "p2 as u8" } else { "0" }),
            "reserve" if own && n == 2 => "let have = (*p0).len(); (*p0).reserve((p1 as usize).saturating_sub(have));".into(),
            "capacity" if own && n == 1 => format!("(*p0).capacity() as {result}"),
            "erase" if own && (2..=3).contains(&n) && (1..n).all(|i| integer(ty(i))) => format!("let v = (*p0).as_mut_vec(); let from = p1 as usize; let to = from + (v.len() - from).min({}); v.drain(from..to); p0", if n == 3 { "p2 as usize" } else { "usize::MAX" }),
            "insert" if own && n == 3 && integer(ty(1)) => format!("let more = ({}).to_vec(); let at = p1 as usize; (*p0).as_mut_vec().splice(at..at, more); p0", letters(2)?),
            "replace" if own && n == 4 && integer(ty(1)) && integer(ty(2)) => format!("let more = ({}).to_vec(); let v = (*p0).as_mut_vec(); let from = p1 as usize; let to = from + (v.len() - from).min(p2 as usize); v.splice(from..to, more); p0", letters(3)?),
            "assign" | "operator=" if own && n == 2 => format!("let all = ({}).to_vec(); *(*p0).as_mut_vec() = all; p0", letters(1)?),
            "remove_prefix" if !own && n == 2 => "*p0 = &(*p0)[p1 as usize..];".into(),
            "remove_suffix" if !own && n == 2 => "*p0 = &(*p0)[..(*p0).len() - p1 as usize];".into(),
            _ if at(result) == Some("i8") && n == 2 && integer(ty(1)) && matches!(name, "operator[]" | "at") => format!("((*p0).as_ptr().add(p1 as usize)) as {result}"),
            _ if at(result) == Some("i8") && n == 1 && name == "front" => format!("(*p0).as_ptr() as {result}"),
            _ if at(result) == Some("i8") && n == 1 && name == "back" => format!("(*p0).as_ptr().add((*p0).len() - 1) as {result}"),
            _ => return None,
        });
    }
    if let Some(done) = super::keys::own_name(owner).and_then(|kind| waiting(kind, name, given, result)) {
        return Some(done);
    }
    if let Some((kind, args)) = super::keys::kind(owner) {
        return held(kind, &args, name, given, result);
    }
    if let Some(elem) = owner.strip_prefix("std::collections::VecDeque<").and_then(|t| t.strip_suffix('>')) {
        return row(elem, name, given, result);
    }
    if let Some(elem) = owner.strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')) {
        let place = "let at = p1.offset_from((*p0).as_ptr()) as usize;";
        let there = |i: &str| format!("(*p0).as_mut_ptr().add({i}) as {result}");
        let value = |i: usize| into(i, ty(i), elem);
        let walks = at(ty(1)) == Some(elem);
        return Some(match name {
            "insert" | "emplace" if n == 3 && walks => format!("{place} let v = {}; (*p0).insert(at, v); {}", value(2)?, there("at")),
            "insert" if n == 4 && walks && integer(ty(2)) => format!("{place} let v = {}; (*p0).splice(at..at, std::iter::repeat_n(v, p2 as usize)); {}", value(3)?, there("at")),
            "insert" if n == 4 && walks && at(ty(2)).is_some() && at(ty(2)) == at(ty(3)) => format!("{place} let n = p3.offset_from(p2) as usize; let more: Vec<{elem}> = (0..n).map(|i| {}).collect(); (*p0).splice(at..at, more); {}", turned("*p2.add(i)", at(ty(2))?, elem)?, there("at")),
            "erase" if n == 2 && walks => format!("{place} (*p0).remove(at); {}", there("at")),
            "erase" if n == 3 && walks => format!("{place} let to = p2.offset_from((*p0).as_ptr()) as usize; (*p0).drain(at..to); {}", there("at")),
            "emplace_back" | "push_back" if n == 2 => format!("let v = {}; (*p0).push(v); {}", value(1)?, if result == "()" { String::new() } else { there("(*p0).len() - 1") }),
            "emplace_back" if n == 1 => format!("(*p0).push(Default::default()); {}", if result == "()" { String::new() } else { there("(*p0).len() - 1") }),
            // `std::stack`
            "push" | "emplace" if n == 2 => format!("let v = {}; (*p0).push(v); {}", value(1)?, if result == "()" { String::new() } else { there("(*p0).len() - 1") }),
            "pop" if n == 1 => "(*p0).pop();".into(),
            "top" if n == 1 => there("(*p0).len() - 1"),
            "insert" if n == 4 && walks && super::keys::place(ty(2)) == Some(elem) && ty(2) == ty(3) => format!("{place} (*p0).splice(at..at, cpp_between(p2, p3).collect::<Vec<_>>()); {}", there("at")),
            "assign" if n == 3 && super::keys::place(ty(1)) == Some(elem) && ty(1) == ty(2) => "let all = cpp_between(p1, p2).collect(); *p0 = all;".into(),
            "assign" if n == 3 && integer(ty(1)) => format!("let v = {}; *p0 = vec![v; p1 as usize];", value(2)?),
            "assign" if n == 3 && walks => "let n = p2.offset_from(p1) as usize; let all: Vec<_> = (0..n).map(|i| (*p1.add(i)).clone()).collect(); *p0 = all;".into(),
            "swap" if n == 2 && ty(1) == ty(0) => "std::ptr::swap(p0, p1);".into(),
            "shrink_to_fit" if n == 1 => "(*p0).shrink_to_fit();".into(),
            "capacity" if n == 1 => format!("(*p0).capacity() as {result}"),
            "size" if n == 1 => format!("(*p0).len() as {result}"),
            "empty" if n == 1 => "(*p0).is_empty()".into(),
            _ => return None,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All bodies stand in one program, which checks what they give against what the C++ standard says.
    #[test]
    fn library_functions_do_what_the_standard_says() {
        let test = "Option<std::sync::Arc<dyn Fn(u32) -> bool + Send + Sync>>";
        let less = "Option<std::sync::Arc<dyn Fn(*const u32, *const u32) -> bool + Send + Sync>>";
        // Name, owner ("" for a free function), parameters, result, checks with F for the function.
        let cases: &[(&str, &str, &[&str], &str, &str)] = &[
            ("min", "", &["*const u32", "*const u32"], "*const u32", "let (a, b) = (5, 5); assert_eq!(F(&a, &b), &raw const a); assert_eq!(*F(&7, &3), 3);"),
            ("max", "", &["*const f32", "*const f32"], "*const f32", "assert_eq!(*F(&1.5, &2.5), 2.5); assert_eq!(*F(&1.0, &f32::NAN), 1.0);"),
            ("clamp", "", &["*const i32", "*const i32", "*const i32"], "*const i32", "assert_eq!((*F(&-4, &0, &9), *F(&40, &0, &9), *F(&4, &0, &9)), (0, 9, 4));"),
            ("swap", "", &["*mut String", "*mut String"], "()", "let (mut a, mut b) = (String::from(\"x\"), String::from(\"yy\")); F(&mut a, &mut b); assert_eq!((a.as_str(), b.as_str()), (\"yy\", \"x\"));"),
            ("exchange", "", &["*mut u32", "*const bool"], "u32", "let mut a = 5; assert_eq!((F(&mut a, &true), a), (5, 1));"),
            ("find", "", &["*const u8", "*const u8", "*const u16"], "*const u8", "let a = [1u8, 44]; let p = a.as_ptr(); assert_eq!((F(p, p.add(2), &44), F(p, p.add(2), &300)), (p.add(1), p.add(2)));"),
            ("erase", "", &["*mut Vec<String>", "*const String"], "u64", "let mut a = vec![String::from(\"x\"), String::from(\"y\"), String::from(\"x\")]; let p = a.as_ptr(); assert_eq!((F(&mut a, p), a.len()), (2, 1));"),
            ("erase_if", "", &["*mut std::collections::VecDeque<u32>", test], "u64", "let mut a = std::collections::VecDeque::from([1u32, 2, 3]); assert_eq!((F(&mut a, Some(std::sync::Arc::new(|v| v != 2))), a.len()), (2, 1));"),
            ("make_heap", "", &["*mut u32", "*mut u32"], "()", "let mut a = [3u32, 9, 2, 7, 5]; let p = a.as_mut_ptr(); F(p, p.add(5)); assert!(a[0] == 9 && a[1] >= a[3] && a[1] >= a[4]);"),
            ("push_heap", "", &["*mut u32", "*mut u32", "crate::std_greater_void"], "()", "let mut a = [2u32, 5, 3, 1]; let p = a.as_mut_ptr(); F(p, p.add(4), std_greater_void); assert!(a[0] == 1 && a[1] == 2);"),
            ("pop_heap", "", &["*mut u32", "*mut u32", "crate::std_greater_void"], "()", "let mut a = [1u32, 2, 3, 5]; let p = a.as_mut_ptr(); F(p, p.add(4), std_greater_void); assert!(a[3] == 1 && a[0] == 2);"),
            ("exchange", "", &["*mut u64", "i32"], "u64", "let mut a = 5; assert_eq!((F(&mut a, -1), a), (5, u64::MAX));"),
            ("exchange", "", &["*mut String", "*mut String"], "String", "let (mut a, mut b) = (String::from(\"x\"), String::from(\"y\")); assert_eq!(F(&mut a, &mut b), \"x\"); assert_eq!(a, \"y\");"),
            ("exchange", "", &["*mut *mut u32", "*mut *mut ()"], "*mut u32", "let mut v = 3; let mut a = &raw mut v; let b = F(&mut a, &mut std::ptr::null_mut()); assert!(a.is_null() && b == &raw mut v);"),
            ("begin", "", &["*const [u16; 3]"], "*const u16", "let a = [7u16, 8, 9]; assert_eq!(*F(&a), 7);"),
            ("end", "", &["*mut [u16; 3]"], "*mut u16", "let mut a = [7u16, 8, 9]; assert_eq!(*F(&mut a).sub(1), 9);"),
            ("size", "", &["*const [u16; 3]"], "u64", "assert_eq!(F(&[1, 2, 3]), 3);"),
            ("abs", "", &["i32"], "i32", "assert_eq!(F(-5), 5);"),
            ("sqrt", "", &["f32"], "f32", "assert_eq!(F(9.0), 3.0);"),
            ("ceil", "", &["f64"], "f64", "assert_eq!(F(1.2), 2.0);"),
            ("nearbyint", "", &["f64"], "f64", "assert_eq!((F(2.5), F(3.5)), (2.0, 4.0));"),
            ("memcpy", "", &["*mut ()", "*const ()", "u64"], "*mut ()", "let a = [1u16, 2, 3]; let mut b = [0u16; 3]; F((&raw mut b).cast(), (&raw const a).cast(), 4); assert_eq!(b, [1, 2, 0]);"),
            ("memset", "", &["*mut ()", "i32", "u64"], "*mut ()", "let mut b = [0u8; 3]; F((&raw mut b).cast(), 0x1ff, 2); assert_eq!(b, [255, 255, 0]);"),
            ("memcmp", "", &["*const ()", "*const ()", "u64"], "i32", "let (a, b) = ([1u8, 200], [1u8, 3]); assert!(F((&raw const a).cast(), (&raw const b).cast(), 2) > 0); assert_eq!(F((&raw const a).cast(), (&raw const b).cast(), 1), 0);"),
            ("strlen", "", &["*const i8"], "u64", "assert_eq!(F(c\"four\".as_ptr().cast()), 4);"),
            ("strncmp", "", &["*const i8", "*const i8", "u64"], "i32", "assert_eq!(F(c\"abc\".as_ptr().cast(), c\"abd\".as_ptr().cast(), 2), 0); assert!(F(c\"abc\".as_ptr().cast(), c\"abd\".as_ptr().cast(), 9) < 0);"),
            ("isdigit", "", &["i32"], "i32", "assert!(F(55) != 0 && F(65) == 0);"),
            ("bit_width", "", &["u32"], "i32", "assert_eq!((F(0), F(1), F(255)), (0, 1, 8));"),
            ("rotl", "", &["u8", "i32"], "u8", "assert_eq!((F(0x81, 1), F(0x81, -1)), (3, 0xc0));"),
            ("bit_cast", "", &["*const f32"], "u32", "assert_eq!(F(&1.0), 0x3f80_0000);"),
            ("get", "Option<u32>", &["*mut Option<u32>"], "*mut u32", "let mut a = Some(3); *F(&mut a) += 1; assert_eq!(a, Some(4));"),
            ("get", "Option<u32>", &["*const Option<u32>"], "*const u32", "let a = Some(3); assert_eq!(*F(&a), 3);"),
            ("WSAStartup", "", &["u16", "*mut ()"], "i32", "assert_eq!(F(0x202, std::ptr::null_mut()), 0);"),
            ("to_string", "", &["f64"], "String", "assert_eq!(F(1.5), \"1.500000\");"),
            ("copy", "", &["*const u8", "*const u8", "*mut u32"], "*mut u32", "let a = [1u8, 2, 3]; let mut b = [9u32; 4]; let p = a.as_ptr(); let q = b.as_mut_ptr(); assert_eq!(F(p, p.add(3), q), q.add(3)); assert_eq!(b, [1, 2, 3, 9]);"),
            ("copy_n", "", &["*const u32", "u64", "*mut u32"], "*mut u32", "let a = [1u32, 2, 3]; let mut b = [0u32; 3]; F(a.as_ptr(), 2, b.as_mut_ptr()); assert_eq!(b, [1, 2, 0]);"),
            ("copy_backward", "", &["*mut u32", "*mut u32", "*mut u32"], "*mut u32", "let mut a = [1u32, 2, 3, 0]; let p = a.as_mut_ptr(); assert_eq!(F(p, p.add(3), p.add(4)), p.add(1)); assert_eq!(a, [1, 1, 2, 3]);"),
            ("fill", "", &["*mut u32", "*mut u32", "*const i32"], "()", "let mut a = [0u32; 3]; let p = a.as_mut_ptr(); F(p, p.add(2), &-1); assert_eq!(a, [u32::MAX, u32::MAX, 0]);"),
            ("iota", "", &["*mut u8", "*mut u8", "i32"], "()", "let mut a = [0u8; 3]; let p = a.as_mut_ptr(); F(p, p.add(3), 255); assert_eq!(a, [255, 0, 1]);"),
            ("find", "", &["*mut u32", "*mut u32", "*const u32"], "*mut u32", "let mut a = [4u32, 5, 6]; let p = a.as_mut_ptr(); assert_eq!((F(p, p.add(3), &5), F(p, p.add(3), &9)), (p.add(1), p.add(3)));"),
            ("find_if", "", &["*mut u32", "*mut u32", test], "*mut u32", "let mut a = [4u32, 5, 6]; let p = a.as_mut_ptr(); assert_eq!(F(p, p.add(3), Some(std::sync::Arc::new(|v| v > 4))), p.add(1));"),
            ("count_if", "", &["*mut u32", "*mut u32", test], "i64", "let mut a = [4u32, 5, 6]; let p = a.as_mut_ptr(); assert_eq!(F(p, p.add(3), Some(std::sync::Arc::new(|v| v > 4))), 2);"),
            ("all_of", "", &["*mut u32", "*mut u32", test], "bool", "let mut a = [4u32, 5]; let p = a.as_mut_ptr(); assert!(F(p, p.add(2), Some(std::sync::Arc::new(|v| v > 3)))); assert!(!F(p, p.add(2), Some(std::sync::Arc::new(|v| v > 4)))); assert!(F(p, p, Some(std::sync::Arc::new(|_| false))));"),
            ("accumulate", "", &["*mut u8", "*mut u8", "i32"], "i32", "let mut a = [200u8, 100]; let p = a.as_mut_ptr(); assert_eq!(F(p, p.add(2), 1), 301);"),
            ("equal", "", &["*mut u8", "*mut u8", "*mut u8"], "bool", "let mut a = [1u8, 2, 1, 3]; let p = a.as_mut_ptr(); assert!(F(p, p.add(1), p.add(2))); assert!(!F(p, p.add(2), p.add(2)));"),
            ("reverse", "", &["*mut u8", "*mut u8"], "()", "let mut a = [1u8, 2, 3]; let p = a.as_mut_ptr(); F(p, p.add(3)); assert_eq!(a, [3, 2, 1]);"),
            ("rotate", "", &["*mut u8", "*mut u8", "*mut u8"], "*mut u8", "let mut a = [1u8, 2, 3]; let p = a.as_mut_ptr(); assert_eq!(F(p, p.add(1), p.add(3)), p.add(2)); assert_eq!(a, [2, 3, 1]);"),
            ("sort", "", &["*mut u32", "*mut u32", less], "()", "let mut a = [2u32, 9, 5]; let p = a.as_mut_ptr(); F(p, p.add(3), Some(std::sync::Arc::new(|a: *const u32, b: *const u32| unsafe { *a > *b }))); assert_eq!(a, [9, 5, 2]);"),
            ("max_element", "", &["*mut u32", "*mut u32"], "*mut u32", "let mut a = [2u32, 9, 9]; let p = a.as_mut_ptr(); assert_eq!(F(p, p.add(3)), p.add(1));"),
            ("lower_bound", "", &["*const u32", "*const u32", "*const u32"], "*const u32", "let a = [2u32, 5, 5, 9]; let p = a.as_ptr(); assert_eq!(F(p, p.add(4), &5), p.add(1));"),
            ("upper_bound", "", &["*const u32", "*const u32", "*const u32"], "*const u32", "let a = [2u32, 5, 5, 9]; let p = a.as_ptr(); assert_eq!(F(p, p.add(4), &5), p.add(3));"),
            ("distance", "", &["*const u32", "*const u32"], "i64", "let a = [2u32, 5]; let p = a.as_ptr(); assert_eq!(F(p, p.add(2)), 2);"),
            ("operator+=", "String", &["*mut String", "*const i8"], "*mut String", "let mut a = String::from(\"x\"); F(&mut a, c\"yz\".as_ptr().cast()); assert_eq!(a, \"xyz\");"),
            ("substr", "String", &["*mut String", "u64", "u64"], "String", "let mut a = String::from(\"hello\"); assert_eq!((F(&mut a, 1, 3), F(&mut a, 3, u64::MAX), F(&mut a, 5, 1)), (\"ell\".into(), \"lo\".into(), String::new()));"),
            ("substr", "&'static str", &["*const &'static str", "u64", "u64"], "&'static str", "assert_eq!(F(&\"hello\", 1, 3), \"ell\");"),
            ("find", "String", &["*const String", "*const String", "u64"], "u64", "let (a, b) = (String::from(\"abcabc\"), String::from(\"bc\")); assert_eq!((F(&a, &b, 0), F(&a, &b, 2), F(&a, &b, 5), F(&a, &String::new(), 6)), (1, 4, u64::MAX, 6));"),
            ("rfind", "&'static str", &["*const &'static str", "i8", "u64"], "u64", "assert_eq!((F(&\"a/b/c\", 47, u64::MAX), F(&\"a/b/c\", 47, 2), F(&\"\", 47, 2)), (3, 1, u64::MAX));"),
            ("find_last_of", "String", &["*const String", "*const i8"], "u64", "let a = String::from(\"a/b\\\\c\"); assert_eq!(F(&a, c\"\\\\/\".as_ptr().cast()), 3);"),
            ("find_first_not_of", "String", &["*const String", "i8", "u64"], "u64", "let a = String::from(\"  x\"); assert_eq!(F(&a, 32, 0), 2);"),
            ("replace", "String", &["*mut String", "u64", "u64", "*const i8"], "*mut String", "let mut a = String::from(\"hello\"); F(&mut a, 1, 3, c\"-\".as_ptr().cast()); assert_eq!(a, \"h-o\");"),
            ("erase", "String", &["*mut String", "u64", "u64"], "*mut String", "let mut a = String::from(\"hello\"); F(&mut a, 3, u64::MAX); assert_eq!(a, \"hel\");"),
            ("insert", "Vec<u8>", &["*mut Vec<u8>", "*const u8", "*mut u8", "*mut u8"], "*mut u8", "let mut a = vec![1u8, 4]; let mut m = [2u8, 3]; let q = m.as_mut_ptr(); let at = a.as_ptr().add(1); assert_eq!(*F(&mut a, at, q, q.add(2)), 2); assert_eq!(a, [1, 2, 3, 4]);"),
            ("erase", "Vec<String>", &["*mut Vec<String>", "*const String"], "*mut String", "let mut a = vec![String::from(\"x\"), String::from(\"y\")]; let at = a.as_ptr(); assert_eq!(*F(&mut a, at), \"y\"); assert_eq!(a.len(), 1);"),
            ("emplace_back", "Vec<u32>", &["*mut Vec<u32>", "i32"], "*mut u32", "let mut a = vec![1u32]; assert_eq!(*F(&mut a, 7), 7); assert_eq!(a, [1, 7]);"),
        ];
        let mut program = String::from("#![allow(unused, clippy::all)]\npub struct std_greater_void;\n");
        let mut main = String::new();
        for (i, (name, owner, given, result, check)) in cases.iter().enumerate() {
            let given: Vec<String> = given.iter().map(|t| (*t).to_owned()).collect();
            let body = if owner.is_empty() { free(name, "", &[], &given, result) } else { method(owner, name, &given, result) };
            let body = body.unwrap_or_else(|| panic!("no body for {owner} {name}"));
            let list: Vec<String> = given.iter().enumerate().map(|(i, t)| format!("p{i}: {t}")).collect();
            program += &format!("fn f{i}({}) -> {result} {{ unsafe {{ {body} }} }}\n", list.join(", "));
            main += &format!("    {{ {} }}\n", check.replace("F(", &format!("f{i}(")));
        }
        program += &format!("fn main() {{ unsafe {{\n{main}}} }}\n");
        let tmp = tempfile::tempdir().unwrap();
        let (file, exe) = (tmp.path().join("b.rs"), tmp.path().join("b.exe"));
        std::fs::write(&file, &program).unwrap();
        let made = std::process::Command::new("rustc").args(["--edition=2024", "-o"]).arg(&exe).arg(&file).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let ran = std::process::Command::new(&exe).output().unwrap();
        assert!(ran.status.success(), "{}\n{program}", String::from_utf8_lossy(&ran.stderr));
        // What is not known stays a gap that says so.
        assert!(free("inflate", "", &[], &["i32".into()], "i32").is_none());
    }
}
