//! The containers of C++ as `holds.rs` has them, and how the project's own types are put in order or found by number.
use super::{Ctx, class, known, types};
use crate::ast::N;

/// The name and the arguments of a type from `holds.rs`: `CppMap`, `[K, V]`.
pub fn kind(ty: &str) -> Option<(&str, Vec<&str>)> {
    let name = ty.strip_prefix("crate::cpp::cpp_own::").or_else(|| ty.strip_prefix("crate::"))?;
    let (name, rest) = name.split_once('<')?;
    let args = types::split_top(rest.strip_suffix('>')?, ",").into_iter().map(str::trim).collect();
    matches!(name, "CppMap" | "CppMultiMap" | "CppSet" | "CppMultiSet" | "CppHashMap" | "CppHashMultiMap" | "CppHashSet" | "CppHashMultiSet" | "CppList" | "CppHeap" | "CppAt" | "CppDequeAt").then_some((name, args))
}

/// What a place in a container shows.
pub fn place(ty: &str) -> Option<&str> {
    if own_name(ty) == Some("CppBack") {
        let of = ty.split_once('<')?.1.strip_suffix('>')?;
        return place(of).or_else(|| of.strip_prefix("*const ").or_else(|| of.strip_prefix("*mut ")));
    }
    let (name, args) = kind(ty)?;
    matches!(name, "CppAt" | "CppDequeAt").then(|| args.first().copied()).flatten()
}

/// If something of this type goes from element to element.
pub fn walks(ty: &str) -> bool {
    place(ty).is_some() || ty.starts_with('*') && !types::is_span(ty)
}

/// A container of the C++ library, or a place in one.
pub fn container(base: &str, ctx: &Ctx<'_>) -> Option<String> {
    let (name, rest) = base.strip_prefix("std::")?.split_once('<')?;
    if types::split_top(base, "::").len() != 2 || base.contains("type-parameter") || base.contains("...") {
        return None;
    }
    let args: Vec<&str> = types::split_top(rest.strip_suffix('>')?, ",").into_iter().map(str::trim).collect();
    let first = *args.first()?;
    let held = |t: &str| Some(types::map_held(t, ctx)).filter(|t| t != "_");
    if let Some(own) = match name {
        "map" => Some("CppMap"),
        "multimap" => Some("CppMultiMap"),
        "set" => Some("CppSet"),
        "multiset" => Some("CppMultiSet"),
        "unordered_map" => Some("CppHashMap"),
        "unordered_multimap" => Some("CppHashMultiMap"),
        "unordered_set" => Some("CppHashSet"),
        "unordered_multiset" => Some("CppHashMultiSet"),
        _ => None,
    } {
        let pairs = usize::from(name.ends_with("map"));
        let key = held(first)?;
        let mut all = vec![key.clone()];
        if pairs == 1 {
            all.push(held(args.get(1)?)?);
        }
        let how = args.get(1 + pairs).copied();
        if name.starts_with("unordered_") {
            if args.get(2 + pairs).is_some_and(|e| !e.starts_with("std::equal_to<")) {
                return None;
            }
            hashed(first, how, ctx);
        } else if let Some(order) = order(first, &key, how, ctx)? {
            all.push(order);
        }
        return Some(format!("{}<{}>", ctx.own(own), all.join(", ")));
    }
    Some(match name {
        "list" => format!("{}<{}>", ctx.own("CppList"), held(first)?),
        "queue" if args.get(1).is_none_or(|c| c.starts_with("std::deque<")) => format!("std::collections::VecDeque<{}>", held(first)?),
        "stack" => format!("Vec<{}>", held(first)?),
        "priority_queue" => {
            let of = held(first)?;
            let order = order(first, &of, args.get(2).copied(), ctx)?.map_or_else(String::new, |o| format!(", {o}"));
            format!("{}<{of}{order}>", ctx.own("CppHeap"))
        }
        _ => {
            let (deque, of) = shown(name, first)?;
            format!("{}<{}>", ctx.own(if deque { "CppDequeAt" } else { "CppAt" }), held(&of)?)
        }
    })
}

/// A pattern for a text, or what goes into it, of `std::format` or fmt.
pub fn pattern(base: &str, ctx: &Ctx<'_>) -> Option<String> {
    let (name, args) = base.split_once('<').unwrap_or((base, ""));
    let fmt = name.starts_with("fmt::");
    let bare = name.trim_start_matches("std::").trim_start_matches("fmt::").trim_start_matches("detail::");
    if args.is_empty() && bare == name || types::split_top(base, "::").last().copied() != Some(&base[base.find(bare)?..]) {
        return None;
    }
    match bare {
        "fstring" | "format_string" | "basic_format_string" | "runtime_format_string" => Some("&'static str".into()),
        "basic_string_view" | "string_view" if fmt => Some("&'static str".into()),
        "join_view" if fmt => Some(ctx.own("CppJoined")),
        "format_args" | "basic_format_args" | "format_arg_store" | "_Format_arg_store" | "__format_arg_store" => Some(ctx.own("CppArgs")),
        _ => None,
    }
}

/// `std::variant<A, B>`.
pub fn picks(base: &str, ctx: &Ctx<'_>) -> Option<String> {
    let of = base.strip_prefix("std::variant<")?.strip_suffix('>')?;
    let all: Vec<String> = types::split_top(of, ",").into_iter().map(|t| types::map_held(t.trim(), ctx)).collect();
    Some(format!("{}<{}>", ctx.own("CppVariant"), types::tuple(&all)))
}

/// `std::atomic` of any kind.
pub fn atomic(ty: &str) -> bool {
    ty.starts_with("std::sync::atomic::Atomic") || own_name(ty) == Some("CppAtomic")
}

/// Locks, threads and time.
pub fn waits(base: &str, ctx: &Ctx<'_>) -> Option<String> {
    // What `<=>` gives is a number here that is compared with 0. Without an order it is not a number.
    match base.trim_start_matches("std::").trim_start_matches("__1::") {
        "strong_ordering" | "weak_ordering" | "partial_ordering" => return Some("f32".into()),
        "tm" if ctx.known.places.project => return Some(ctx.own("CppDate")),
        "stat" if ctx.known.places.project => return Some(ctx.own("CppStat")),
        "dirent" if ctx.known.places.project => return Some(ctx.own("CppEntry")),
        "passwd" if ctx.known.places.project => return Some(ctx.own("CppUser")),
        "_Literal_zero" | "__cmp_cat::__unspec" | "_CmpUnspecifiedParam" => return Some("i32".into()),
        _ => {}
    }
    if let Some(name) = base.strip_prefix("std::").filter(|n| !n.starts_with("chrono::")) {
        let own = match name.split('<').next()? {
            "mutex" | "recursive_mutex" | "shared_mutex" | "timed_mutex" | "recursive_timed_mutex" | "shared_timed_mutex" | "_Mutex_base" => "CppMutex",
            "lock_guard" | "scoped_lock" | "unique_lock" | "shared_lock" if name.ends_with('>') => "CppLock",
            "condition_variable" | "condition_variable_any" => "CppSignal",
            "thread" | "jthread" => "CppThread",
            "thread::id" | "__thread_id" => return Some("u64".into()),
            "stop_token" | "stop_source" => "CppStop",
            "stop_callback" if name.ends_with('>') => return Some(ctx.own("CppStopCall")),
            "counting_semaphore" | "binary_semaphore" => "CppCount",
            "tm" => "CppDate",
            "reference_wrapper" | "back_insert_iterator" if name.ends_with('>') && types::split_top(name, "::").len() == 1 => {
                let of = types::split_top(name.split_once('<')?.1.strip_suffix('>')?, ",").first()?.trim();
                return Some(format!("{}<{}>", ctx.own(if name.starts_with('r') { "CppRef" } else { "CppPush" }), types::map_basic(of, ctx)));
            }
            _ => return None,
        };
        return (types::split_top(name, "::").len() == 1).then(|| ctx.own(own));
    }
    let name = base.trim_start_matches("std::");
    let time = |rep: &str, n: &str, d: &str| Some(format!("{}<{rep}, {n}, {d}>", ctx.own("CppTime")));
    let bare = name.strip_prefix("chrono::").unwrap_or(name);
    let (kind, args) = bare.split_once('<').map_or((bare, vec![]), |(k, a)| (k, types::split_top(a.strip_suffix('>').unwrap_or(a), ",").into_iter().map(str::trim).collect()));
    if bare == name && (args.is_empty() || !matches!(kind, "duration" | "time_point")) {
        return None;
    }
    match kind {
        "duration" => {
            let rep = types::map_cpp_type(args.first()?, ctx);
            let Some(ratio) = args.get(1) else { return time(&rep, "1", "1") };
            let ratio = ratio.trim_start_matches("std::").strip_prefix("ratio<")?.strip_suffix('>')?;
            let (n, d) = ratio.split_once(',').unwrap_or((ratio, "1"));
            time(&rep, n.trim(), d.trim())
        }
        "nanoseconds" => time("i64", "1", "1000000000"),
        "microseconds" => time("i64", "1", "1000000"),
        "milliseconds" => time("i64", "1", "1000"),
        "seconds" => time("i64", "1", "1"),
        "minutes" => time("i32", "60", "1"),
        "hours" => time("i32", "3600", "1"),
        "days" => time("i32", "86400", "1"),
        "time_point" => {
            let of = match args.get(1) {
                Some(t) => types::map_cpp_type(t, ctx),
                None if args[0].ends_with("system_clock") => time("i64", "1", "10000000")?,
                None => time("i64", "1", "1000000000")?,
            };
            Some(format!("{}<{of}>", ctx.own("CppWhen")))
        }
        _ => None,
    }
}

/// Digests and ciphers of Crypto++, which `ciphers.rs` has.
pub fn ciphers(base: &str, ctx: &Ctx<'_>) -> Option<String> {
    let digest = |name: &str| match name.trim().trim_start_matches("CryptoPP::") {
        "SHA1" => Some(1),
        "SHA256" => Some(2),
        "MD5" | "Weak::MD5" | "Weak1::MD5" => Some(5),
        _ => None,
    };
    let name = base.trim_start_matches("::").strip_prefix("CryptoPP::")?;
    if !ctx.known.places.project {
        return None;
    }
    if let Some(n) = digest(name) {
        return Some(format!("{}<{n}>", ctx.own("CppDigest")));
    }
    if let Some(n) = name.strip_prefix("HMAC<").and_then(|t| digest(t.strip_suffix('>')?)) {
        return Some(format!("{}<{n}>", ctx.own("CppHmac")));
    }
    if matches!(name, "CMAC<CryptoPP::Rijndael>" | "CMAC<CryptoPP::AES>") {
        return Some(ctx.own("CppCmac"));
    }
    if matches!(name, "AutoSeededRandomPool") {
        return Some(ctx.own("CppSecret"));
    }
    if name.starts_with("CipherModeFinalTemplate_CipherHolder<") && name.contains("Rijndael::") {
        let mode = if name.contains("CTR_ModePolicy") { 0 } else if name.ends_with("CBC_Encryption>") { 1 } else if name.ends_with("CBC_Decryption>") { 2 } else { return None };
        return Some(format!("{}<{mode}>", ctx.own("CppCipher")));
    }
    super::crypto::class(name, ctx)
}

/// One of `ciphers`, made from a key: `HMAC(key, size)`, `Encryption(key, size, start)`.
pub fn cipher_made(ty: &str, args: &[String]) -> Option<String> {
    let bytes = |at: &str, n: &str| format!("crate::cpp::cpp_own::cpp_bytes(({at}) as *const u8, ({n}) as usize)");
    let set = match (own_name(ty)?, args) {
        ("CppDigest" | "CppHmac" | "CppCmac" | "CppCipher" | "CppSecret", []) | ("CppSecret", _) => return Some(format!("<{ty}>::default()")),
        ("CppHmac" | "CppCmac", [key, n]) => bytes(key, n),
        ("CppCipher", [key, n, start, ..]) => format!("{}, {}", bytes(key, n), bytes(start, "16")),
        _ => return None,
    };
    Some(format!("{{ let mut __c = <{ty}>::default(); __c.set({set}); __c }}"))
}

/// The methods of `ciphers`.
pub fn cipher_method(owner: &str, name: &str, given: &[String], result: &str) -> Option<String> {
    if let Some(done) = super::crypto::method(owner, name, given, result) {
        return Some(done);
    }
    let kind = own_name(owner)?;
    let n = given.len();
    let data = |at: usize, len: usize| format!("cpp_bytes(p{at} as *const u8, p{len} as usize)");
    let size = "<_>::min(p2 as usize, all.len())";
    if matches!(kind, "CppDigest" | "CppHmac" | "CppCmac") {
        // A digest of something at once does not use what came before.
        let fresh = if kind == "CppDigest" { "*p0 = Default::default();" } else { "let _ = (*p0).done();" };
        return Some(match name {
            "Update" if n == 3 => format!("(*p0).feed({});", data(1, 2)),
            "Final" if n == 2 => "let all = (*p0).done(); cpp_digest_to(p1 as *mut u8, &all, all.len());".into(),
            "TruncatedFinal" if n == 3 => format!("let all = (*p0).done(); cpp_digest_to(p1 as *mut u8, &all, {size});"),
            "Restart" if n == 1 => fresh.into(),
            "DigestSize" | "TagSize" if n == 1 => format!("<{owner}>::SIZE as {result}"),
            "SetKey" if n >= 3 && kind != "CppDigest" => format!("(*p0).set({});", data(1, 2)),
            "CalculateDigest" if n == 4 => format!("{fresh} (*p0).feed({}); let all = (*p0).done(); cpp_digest_to(p1 as *mut u8, &all, all.len());", data(2, 3)),
            "CalculateTruncatedDigest" if n == 5 => format!("{fresh} (*p0).feed({}); let all = (*p0).done(); cpp_digest_to(p1 as *mut u8, &all, p2 as usize);", data(3, 4)),
            "Verify" if n == 2 => "let all = (*p0).done(); cpp_bytes(p1 as *const u8, all.len()) == all".into(),
            "VerifyDigest" if n == 4 => format!("{fresh} (*p0).feed({}); let all = (*p0).done(); cpp_bytes(p1 as *const u8, all.len()) == all", data(2, 3)),
            _ => return None,
        });
    }
    if kind == "CppCipher" {
        return Some(match name {
            "SetKeyWithIV" if n == 4 || n == 5 => format!("(*p0).set({}, cpp_bytes(p3 as *const u8, 16));", data(1, 2)),
            "Resynchronize" if n == 2 || n == 3 => "(*p0).again(cpp_bytes(p1 as *const u8, 16));".into(),
            "Seek" if n == 2 => "(*p0).seek(p1 as u64);".into(),
            "ProcessData" | "ProcessString" if n == 4 => "(*p0).run(p1 as *mut u8, p2 as *const u8, p3 as usize);".into(),
            "ProcessString" if n == 3 => "(*p0).run(p1 as *mut u8, p1 as *const u8, p2 as usize);".into(),
            _ => return None,
        });
    }
    if kind == "CppSecret" {
        return Some(match name {
            "GenerateBlock" if n == 3 => "if p2 > 0 { (*p0).fill(std::slice::from_raw_parts_mut(p1 as *mut u8, p2 as usize)); }".into(),
            "GenerateByte" if n == 1 => "let mut b = [0u8]; (*p0).fill(&mut b); b[0]".into(),
            "GenerateWord32" if n == 3 => "let mut b = [0u8; 8]; (*p0).fill(&mut b); let room = u64::from(p2 - p1) + 1; p1 + (u64::from_ne_bytes(b) % room) as u32".into(),
            _ => return None,
        });
    }
    None
}

/// The name of one of our own types without its arguments.
pub fn own_name(ty: &str) -> Option<&str> {
    let name = ty.strip_prefix("crate::cpp::cpp_own::").or_else(|| ty.strip_prefix("crate::"))?;
    name.split('<').next()
}

/// What an iterator shows, as the libraries of Visual C++ and of Clang write it, and if it is one of a deque.
fn shown(name: &str, inner: &str) -> Option<(bool, String)> {
    // `_List_val<_List_simple_types<T>>`
    let simple = || -> Option<String> {
        let from = inner.find("_simple_types<")? + "_simple_types<".len();
        let rest = &inner[from..];
        let mut depth = 1;
        let end = rest.char_indices().find(|(_, c)| { match c { '<' => depth += 1, '>' => depth -= 1, _ => {} } depth == 0 })?.0;
        types::split_top(&rest[..end], ",").first().map(|t| t.trim().to_owned())
    };
    Some(match name {
        "_Tree_iterator" | "_Tree_const_iterator" | "_Tree_unchecked_iterator" | "_Tree_unchecked_const_iterator" | "_List_iterator" | "_List_const_iterator"
        | "_List_unchecked_iterator" | "_List_unchecked_const_iterator" => (false, simple()?),
        "_Deque_iterator" | "_Deque_const_iterator" | "_Deque_unchecked_iterator" | "_Deque_unchecked_const_iterator" => (true, simple()?),
        "__map_iterator" | "__map_const_iterator" | "__hash_map_iterator" | "__hash_map_const_iterator" => {
            let (_, rest) = inner.strip_prefix("std::")?.split_once('<')?;
            shown("__tree_iterator", types::split_top(rest.strip_suffix('>')?, ",").first()?.trim())?
        }
        "__tree_iterator" | "__tree_const_iterator" | "__hash_iterator" | "__hash_const_iterator" => {
            // A hash table says its node: `__hash_node<__hash_value_type<K, V>, void *> *`.
            let of = inner.strip_prefix("std::__hash_node<").map_or(inner, |t| types::split_top(t, ",")[0].trim());
            let pair = ["std::__value_type<", "std::__hash_value_type<"].iter().find_map(|p| of.strip_prefix(p)).and_then(|t| t.strip_suffix('>'));
            (false, pair.map_or_else(|| of.to_owned(), |p| format!("std::pair<{p}>")))
        }
        "__list_iterator" | "__list_const_iterator" => (false, inner.to_owned()),
        "__deque_iterator" => (true, inner.to_owned()),
        _ => return None,
    })
}

/// The type that puts the keys in order. The inner None is the usual `<`, the outer one says that it is not known.
fn order<'a>(said: &str, key: &str, how: Option<&str>, ctx: &Ctx<'a>) -> Option<Option<String>> {
    match how {
        None => {}
        Some(h) if h.starts_with("std::less<") => {}
        Some(h) if h.starts_with("std::greater<") => {
            less(said, ctx);
            return Some(Some(ctx.own("CppTurned")));
        }
        Some(h) => {
            let path = types::map_cpp_type(h, ctx);
            let call = ctx.known.records(h).into_iter().find_map(|r| operator(r, "operator()", ctx))?;
            let (a, b) = (given(call, 0, "a")?, given(call, 1, "b")?);
            let name = class::method_name(call.id, "operator()", ctx);
            if path.starts_with(super::library::MODULE) {
                // How a library puts its keys in order, where that is known here.
                let does = if h.ends_with("httplib::detail::ci") { "a.bytes().map(|c| c.to_ascii_lowercase()).lt(b.bytes().map(|c| c.to_ascii_lowercase()))".to_owned() } else { format!("unimplemented!(\"{h}\")") };
                super::library::add(&format!("cpp_order_{}", types::mangle_template_type(&format!("{path} {key}"))), format!("impl {}<{key}> for {path} {{\n    fn first(a: &{key}, b: &{key}) -> bool {{ {does} }}\n}}", ctx.own("CppOrder")), ctx);
                return Some(Some(path));
            }
            let made = format!("impl {}<{key}> for {path} {{\n    fn first(a: &{key}, b: &{key}) -> bool {{ let mut order = <{path}>::default(); #[allow(unused_unsafe)] unsafe {{ order.{name}({a}, {b}) }} }}\n}}", ctx.own("CppOrder"));
            super::library::add(&format!("cpp_order_{}", types::mangle_template_type(&format!("{path} {key}"))), made, ctx);
            return Some(Some(path));
        }
    }
    less(said, ctx);
    Some(None)
}

/// A method of the class itself.
fn operator<'a>(record: N<'a>, name: &str, _ctx: &Ctx<'a>) -> Option<N<'a>> {
    record.inner().iter().find(|m| m.kind == "CXXMethodDecl" && m.name() == name).copied()
}

/// The key `it` for parameter `i`.
fn given(call: N<'_>, i: usize, it: &str) -> Option<String> {
    let p = call.inner().iter().filter(|p| p.kind == "ParmVarDecl").nth(i)?;
    Some(if types::held(p.plain_type()).is_some() { format!("&raw const *{it}") } else { format!("{it}.clone()") })
}

/// The types that a pair, a tuple or a table is made of, or the type itself.
fn inside(said: &str) -> Vec<String> {
    let said = types::strip_cv(said);
    match ["std::pair<", "std::tuple<", "std::array<", "std::vector<", "std::variant<"].iter().find_map(|p| said.strip_prefix(p)).and_then(|t| t.strip_suffix('>')) {
        Some(args) => types::split_top(args, ",").into_iter().filter(|a| !a.contains("std::allocator<")).flat_map(|a| inside(a.trim())).collect(),
        // What the places in a list lead to.
        None => match types::iterator(&said) {
            Some(place) => inside(place.trim_end_matches(['*', ' '])),
            None => vec![said],
        }
    }
}

/// A class of the project with its Rust type, unless its keys were written before.
fn own_class<'a>(said: &str, what: &str, ctx: &Ctx<'a>) -> Option<(N<'a>, String, String)> {
    let record = ctx.known.records(said).into_iter().find(|r| ctx.known.places.class(r.id).is_some())?;
    let ty = types::map_cpp_type(said, ctx);
    if ty.contains(['<', '[', '(']) || known::is_plain(&ty) || ty == "String" {
        return None;
    }
    let name = format!("cpp_{what}_{}", types::mangle_template_type(&ty));
    (!super::library::has(&name, ctx)).then_some((record, ty, name))
}

/// Makes sure that `<` is there for this type.
pub fn less(said: &str, ctx: &Ctx<'_>) {
    for one in inside(said) {
        let Some((record, ty, name)) = own_class(&one, "less", ctx) else { continue };
        super::library::add(&name, String::new(), ctx);
        let body = match operator(record, "operator<", ctx) {
            Some(m) => given(m, 0, "other").map(|b| format!("(*(&raw const *self).cast_mut()).{}({b})", class::method_name(m.id, "operator<", ctx))),
            None => {
                let parts: Vec<String> = known::fields_of(record).iter().map(|(f, k)| {
                    less(k.plain_type(), ctx);
                    format!("if self.{f}.cpp_less(&other.{f}) {{ return true; }} if other.{f}.cpp_less(&self.{f}) {{ return false; }}")
                }).collect();
                Some(format!("{} false", parts.join(" ")))
            }
        };
        let Some(body) = body else { continue };
        super::library::add(&name, format!("impl {0} for {ty} {{\n    fn cpp_less(&self, other: &Self) -> bool {{ use {0}; #[allow(unused_unsafe)] unsafe {{ {body} }} }}\n}}", ctx.own("CppLess")), ctx);
    }
}

/// `a == b` for two of one class whose `==` C++ makes by itself.
pub fn same<'a>(left: N<'a>, right: N<'a>, a: &str, b: &str, ctx: &Ctx<'a>) -> Option<String> {
    let [x, y] = [left, right].map(|n| types::strip_cv(n.plain_type().trim_end_matches(['&', ' '])));
    let ty = types::map_cpp_type(&x, ctx);
    if ty != types::map_cpp_type(&y, ctx) || ty.contains(['<', '[', '(']) || !ctx.known.records(&x).into_iter().any(|r| ctx.known.places.class(r.id).is_some()) {
        return None;
    }
    hashed(&x, None, ctx);
    Some(format!("{{ use {0}; ({a}).cpp_same(&({b})) }}", ctx.own("CppHash")))
}

/// Makes sure that this type has a number and `==`.
pub fn hashed(said: &str, how: Option<&str>, ctx: &Ctx<'_>) {
    for one in inside(said) {
        let Some((record, ty, name)) = own_class(&one, "hash", ctx) else { continue };
        super::library::add(&name, String::new(), ctx);
        let same = operator(record, "operator==", ctx).filter(|m| !m.is_defaulted).and_then(|m| {
            given(m, 0, "other").map(|b| format!("(*(&raw const *self).cast_mut()).{}({b})", class::method_name(m.id, "operator==", ctx)))
        }).unwrap_or_else(|| {
            let parts: Vec<String> = known::fields_of(record).iter().map(|(f, k)| {
                hashed(k.plain_type(), None, ctx);
                format!("self.{f}.cpp_same(&other.{f})")
            }).collect();
            if parts.is_empty() { "true".into() } else { parts.join(" && ") }
        });
        // Any number is right that is the same for equal ones. The project's own is the fast one.
        let own = how.filter(|h| !h.starts_with("std::hash<")).map_or_else(|| ctx.known.records("std::hash"), |h| ctx.known.records(h));
        let number = own.into_iter().find_map(|r| {
            let call = operator(r, "operator()", ctx)?;
            let takes = call.inner().iter().find(|p| p.kind == "ParmVarDecl")?;
            let place = &ctx.known.places.class(r.id)?.path;
            (types::map_cpp_type(&types::strip_cv(takes.plain_type().trim_end_matches(['&', ' '])), ctx) == ty)
                .then(|| given(call, 0, "self").map(|a| format!("<{place}>::default().{}({a}) as u64", class::method_name(call.id, "operator()", ctx)))).flatten()
        }).unwrap_or_else(|| "0".into());
        super::library::add(&name, format!("impl {0} for {ty} {{\n    fn cpp_hash(&self) -> u64 {{ #[allow(unused_unsafe)] unsafe {{ {number} }} }}\n    fn cpp_same(&self, other: &Self) -> bool {{ use {0}; #[allow(unused_unsafe)] unsafe {{ {same} }} }}\n}}", ctx.own("CppHash")), ctx);
    }
}
