//! Maps C++ clang `qualType` strings into Rust types for `draft_cpp`.
use super::Ctx;
use crate::types::ident;

pub fn is_const_qualified(raw: &str) -> bool {
    // What the arguments of a template say is not about the type itself.
    let mut depth = 0;
    let own: String = raw.chars().filter(|c| {
        if *c == '<' { depth += 1 }
        let own = depth == 0;
        if *c == '>' { depth -= 1 }
        own
    }).collect();
    let t = own.trim();
    t.starts_with("const ") || t.contains(" const") || t.ends_with("const")
}

/// True when the variable itself cannot change. `const char*` can be moved to other text.
pub fn is_fixed(raw: &str) -> bool {
    let t = raw.trim();
    if t.ends_with('&') {
        return false;
    }
    match t.rfind('*') {
        Some(at) if !t[at..].contains('>') => is_const_qualified(&t[at + 1..]),
        _ => is_const_qualified(t),
    }
}

/// Strips `const` and `volatile` from a C++ type, but not from the arguments of a template, and words like `struct`.
pub fn strip_cv(raw: &str) -> String {
    let mut depth = 0i32;
    let mut out: Vec<&str> = Vec::new();
    for word in raw.split_whitespace() {
        let qualifier = matches!(word, "const" | "volatile" | "constexpr" | "__restrict" | "restrict" | "_Nonnull" | "_Nullable" | "_Null_unspecified");
        if !(qualifier && depth <= 0) && !matches!(word, "struct" | "union" | "class" | "enum" | "typename") {
            out.push(word);
        }
        depth += word.matches('<').count() as i32 - word.matches('>').count() as i32;
    }
    out.join(" ")
}

/// What stands behind all pointers and references: `const T *const` -> `T`
pub fn behind(raw: &str) -> String {
    let mut said = raw.trim();
    loop {
        let next = said.trim_end_matches(['*', '&', ' ']).trim_end_matches("*const").trim_end();
        if next == said {
            return strip_cv(said);
        }
        said = next;
    }
}

/// Templates of the standard library that are known here.
pub const STANDARD: &[&str] = &["map", "multimap", "set", "multiset", "unordered_map", "unordered_multimap", "unordered_set", "unordered_multiset", "list", "deque", "queue", "stack", "priority_queue",
    "_Tree_iterator", "_Tree_const_iterator", "_List_iterator", "_List_const_iterator", "_Deque_iterator", "_Deque_const_iterator", "_Vector_iterator", "_Vector_const_iterator", "_String_iterator", "_String_const_iterator", "_String_view_iterator",
    "__map_iterator", "__map_const_iterator", "__tree_iterator", "__tree_const_iterator", "__list_iterator", "__list_const_iterator", "__hash_map_iterator", "__hash_map_const_iterator", "__hash_iterator", "__hash_const_iterator", "__wrap_iter", "__deque_iterator",
    "scoped_lock", "lock_guard", "unique_lock", "shared_lock",
    "basic_string", "basic_string_view", "vector", "shared_ptr", "unique_ptr", "weak_ptr", "optional", "pair", "tuple", "array", "function", "span", "atomic"];

/// How the type for a `std::function` begins.
pub const FUNCTION: &str = "Option<std::sync::Arc<dyn Fn";

/// `CppShared`, `CppWeak` or `CppUnique`, and what it points to.
pub fn smart(ty: &str) -> Option<(&str, &str)> {
    let (name, of) = ty.strip_suffix('>')?.split_once('<')?;
    let name = name.strip_prefix("crate::")?.trim_start_matches("cpp::cpp_own::");
    matches!(name, "CppShared" | "CppWeak" | "CppUnique").then_some((name, of))
}

/// The first argument of `name<A, B>`.
fn first_of<'t>(base: &'t str, name: &str) -> Option<&'t str> {
    split_top(base.strip_prefix(name)?.strip_suffix('>')?, ",").first().map(|t| t.trim())
}

/// `_TVal`: a name that only means something inside of a class of the library.
pub fn inner_name(said: &str) -> bool {
    let mut letters = said.trim().chars();
    letters.next() == Some('_') && letters.next().is_some_and(char::is_uppercase) && letters.all(|c| c.is_alphanumeric() || c == '_')
}

/// A lambda has no name for its type, so it is kept like a `std::function`.
pub fn lambda(raw: &str, ctx: &Ctx<'_>) -> Option<String> {
    let says = (*ctx.known.places.lambdas.get(strip_cv(raw).as_str())?)?;
    let (result, params) = crate::compare_cpp::split_fn_signature(says)?;
    let params: Vec<String> = params.iter().map(|p| map_held(p, ctx)).collect();
    let result = map_held(ctx.known.places.lambda_gives.get(strip_cv(raw).as_str()).copied().filter(|_| inner_name(result)).unwrap_or(result), ctx);
    if result == "_" || params.iter().any(|p| p == "_") {
        return None;
    }
    Some(format!("{FUNCTION}({}){}>>", params.join(", "), if result == "()" { String::new() } else { format!(" -> {result}") }))
}

/// The type without what it only promises: `noexcept(...)`, `__attribute__((...))`, `_Nonnull`.
fn tidy(raw: &str) -> std::borrow::Cow<'_, str> {
    let mut out = std::borrow::Cow::Borrowed(raw);
    for mark in ["_Nonnull", "_Nullable", "_Null_unspecified"] {
        if out.contains(mark) {
            out = out.replace(mark, "").into();
        }
    }
    for mark in [" noexcept(", "__attribute__("] {
        while let Some(from) = out.find(mark) {
            let mut depth = 0;
            let open = from + mark.len() - 1;
            let Some((to, _)) = out[open..].char_indices().find(|(_, c)| {
                depth += match c { '(' => 1, ')' => -1, _ => 0 };
                depth == 0
            }) else { break };
            out = format!("{}{}", &out[..from], &out[open + to + 1..]).into();
        }
    }
    out
}

/// Sanitizes a qualified C++ type name (like `core::Vec2` or `std::vector<int>`) into a Rust type path.
fn clean_type_name(raw: &str, ctx: &Ctx<'_>) -> String {
    // `enum : u8 { … } state;`, which Clang also calls `(unnamed at …)`.
    if raw.ends_with(')') && let Some(from) = raw.rfind("(unnamed ").or_else(|| raw.rfind("(anonymous ")).filter(|i| raw[..*i].is_empty() || raw[..*i].ends_with("::"))
        && raw[..from].matches('<').count() == raw[..from].matches('>').count() {
        if let Some(of) = unnamed_place(&raw[from..]).and_then(|at| ctx.known.places.unnamed_enums.get(&at)) {
            return map_cpp_type(of, ctx);
        }
        if raw.contains(" enum at ") && let Some(name) = unnamed_type(raw) {
            return name;
        }
    }
    let base = strip_cv(raw);
    if let Some(call) = ctx.calls_here.get(&base) {
        return call.clone();
    }
    if ctx.types_here.contains(&base) {
        return ident(&base);
    }
    if base.contains("iterator_traits<") && base.ends_with(">::difference_type") {
        return "i64".into();
    }
    // Words of a library that only change how a type is taken.
    if let Some((kind, inner)) = base.trim_start_matches("std::").strip_suffix(">::type").and_then(|t| t.split_once('<')).filter(|(k, _)| matches!(*k, "add_const" | "add_volatile" | "add_cv" | "remove_const" | "remove_volatile" | "remove_cv" | "remove_reference" | "remove_cvref" | "type_identity" | "decay")) {
        let _ = kind;
        return map_cpp_type(inner.trim_end_matches(['&', ' ']), ctx);
    }
    if let Some(inner) = ["remove_reference_t<", "remove_cv_t<", "remove_cvref_t<", "remove_const_t<", "add_const_t<"].iter().find_map(|k| base.trim_start_matches("std::").strip_prefix(k)).and_then(|s| s.strip_suffix('>')) {
        let inner = inner.trim_end_matches(['&', ' ']);
        // Clang leaves out `std::` there.
        let said = if inner.split_once('<').is_some_and(|(name, _)| STANDARD.contains(&name)) { format!("std::{inner}") } else { inner.to_owned() };
        return map_cpp_type(&said, ctx);
    }
    if let Some(inner) = base.strip_prefix("std::pair<").and_then(|s| s.strip_suffix('>')) && let [a, b] = split_top(inner, ",").as_slice() {
        return format!("({}, {})", map_held(a.trim(), ctx), map_held(b.trim(), ctx));
    }
    // Nothing in Rust keeps nothing, but `()` is `void` here already: an empty one stays a library's.
    if let Some(inner) = base.strip_prefix("std::tuple<").and_then(|s| s.strip_suffix('>')).filter(|i| !i.trim().is_empty() && !i.contains("...")) {
        return tuple(&split_top(inner, ",").into_iter().map(|t| map_held(t.trim(), ctx)).collect::<Vec<_>>());
    }
    if let Some(own) = super::keys::container(&base, ctx).or_else(|| super::keys::pattern(&base, ctx)).or_else(|| super::keys::waits(&base, ctx)).or_else(|| super::keys::ciphers(&base, ctx)).or_else(|| super::keys::picks(&base, ctx)).or_else(|| super::ranges::kind(&base, ctx)).or_else(|| super::wide::kind(&base)).or_else(|| super::streams::kind(&base, ctx)) {
        return own;
    }
    if let Some(inner) = first_of(&base, "std::deque<") {
        return format!("std::collections::VecDeque<{}>", map_basic(inner, ctx));
    }
    if let Some(inner) = first_of(&base, "std::vector<").or_else(|| first_of(&base, "std::initializer_list<")).or_else(|| first_of(&base, "initializer_list<")) {
        return format!("Vec<{}>", map_basic(inner, ctx));
    }
    if let Some(inner) = base.strip_prefix("std::optional<").and_then(|s| s.strip_suffix('>')) {
        return format!("Option<{}>", map_basic(inner, ctx));
    }
    if let Some(inner) = base.strip_prefix("std::unique_ptr<").and_then(|s| s.strip_suffix('>'))
        // With its own way to delete, it is something else.
        && split_top(inner, ",").get(1).is_none_or(|d| d.trim().starts_with("std::default_delete<") || d.contains("(*)("))
        && let Some(inner) = split_top(inner, ",").first().map(|t| t.trim()) {
        if split_top(&base["std::unique_ptr<".len()..base.len() - 1], ",").get(1).is_some_and(|d| d.contains("(*)(")) {
            return format!("{}<{}>", ctx.own("CppHeld"), map_basic(inner, ctx));
        }
        // A table of which only the start is kept: a list.
        return match inner.strip_suffix("[]") {
            Some(of) => format!("Vec<{}>", map_basic(of, ctx)),
            None => format!("{}<{}>", ctx.own("CppUnique"), map_basic(inner, ctx)),
        };
    }
    if base.starts_with("std::enable_shared_from_this<") {
        return ctx.own("CppKnown");
    }
    if base.starts_with("std::istreambuf_iterator<char") {
        return ctx.own("CppReads");
    }
    for (name, own) in [("std::shared_ptr<", "CppShared"), ("std::weak_ptr<", "CppWeak"), ("std::_Ptr_base<", "CppShared")] {
        if let Some(inner) = base.strip_prefix(name).and_then(|s| s.strip_suffix('>')) {
            return format!("{}<{}>", ctx.own(own), map_basic(inner, ctx));
        }
    }
    if let Some(inner) = base.strip_prefix("std::function<").and_then(|s| s.strip_suffix('>'))
        && let Some(open) = crate::compare_cpp::opens(inner)
        && let Some(call) = map_basic(&format!("{}(*){}", &inner[..open], &inner[open..]), ctx).strip_prefix("Option<fn").and_then(|t| t.strip_suffix('>')) {
        return format!("{FUNCTION}{call}>>");
    }
    if let Some(call) = lambda(&base, ctx) {
        return call;
    }
    if let Some(inner) = base.strip_prefix("std::atomic<").and_then(|s| s.strip_suffix('>')) {
        let of = map_basic(inner, ctx);
        if of == "bool" || matches!(of.as_bytes(), [b'i' | b'u', b'0'..=b'9' | b's', ..]) {
            return format!("std::sync::atomic::Atomic{}{}", of[..1].to_uppercase(), &of[1..]);
        }
        return format!("{}<{of}>", ctx.own("CppAtomic"));
    }
    if let Some(inner) = base.strip_prefix("std::array<").and_then(|s| s.strip_suffix('>'))
        && let Some((elem, len)) = inner.rsplit_once(',')
    {
        let known = ctx.known.places.length(len, &ctx.scope);
        // A length of a library is only known where Clang works the type out.
        if known == len.trim() && !known.starts_with(|c: char| c.is_ascii_digit()) && let Some(is) = ctx.known.places.sugar(&base).filter(|is| is.starts_with("std::array<") && *is != base) {
            return map_basic(is, ctx);
        }
        return format!("[{}; {}]", map_basic(elem.trim(), ctx), known);
    }
    if let Some(inner) = base.strip_prefix("std::span<").and_then(|s| s.strip_suffix('>')) {
        let of = split_top(inner, ",").first().map_or(inner, |t| t.trim());
        return format!("*{} [{}]", if is_const_qualified(of) { "const" } else { "mut" }, map_basic(of, ctx));
    }
    // `const char *[12]`: the texts are fixed, the pointers to them are not.
    let table = if bracket(raw.trim()).is_some_and(|i| raw.trim()[..i].trim_end().ends_with('*')) { raw.trim() } else { base.as_str() };
    // `int[4][3]` is four times `int[3]`.
    if table.ends_with(']')
        && let Some((elem, rest)) = bracket(table).map(|i| (&table[..i], &table[i + 1..]))
        && let Some((len, rest)) = rest.split_once(']')
        && rest.starts_with('[')
    {
        return format!("[{}; {}]", map_basic(&format!("{}{rest}", elem.trim()), ctx), ctx.known.places.length(len, &ctx.scope));
    }
    // Array syntax `int[4]`.
    if table.ends_with(']')
        && let Some(open) = bracket(table)
        && let Some(close) = table.rfind(']')
        && close > open
    {
        let elem = map_basic(table[..open].trim(), ctx);
        let len = table[open + 1..close].trim();
        if !len.is_empty() {
            return format!("[{elem}; {}]", ctx.known.places.length(len, &ctx.scope));
        }
        return format!("Vec<{elem}>");
    }
    if let Some(pointer) = iterator(&base) {
        return map_basic(&pointer, ctx);
    }
    if let Some(name) = unnamed_type(&base) {
        return ctx.known.places.type_(&name, &ctx.scope).cloned()
            .or_else(|| ctx.known.places.foreign.contains(&name).then(|| super::library::unnamed(&name, ctx))).unwrap_or(name);
    }
    if !base.starts_with("(lambda at ") && let Some(path) = ctx.known.places.type_(&base, &ctx.scope) {
        super::library::announced(path, ctx);
        return ctx.known.places.numbers.borrow().get(path).unwrap_or(path).clone();
    }
    // `template <class T> using F = void (T::*)(int);`
    if base.contains('<') && let Some(is) = ctx.known.places.sugar(&base).filter(|is| !is.contains(base.as_str())) {
        return map_cpp_type(is, ctx);
    }
    if let Some(path) = ctx.known.places.unmade(&base, &ctx.scope).filter(|_| ctx.known.places.project && !base.starts_with("(lambda at ")) {
        super::library::unmade(&path, &base, ctx);
        return path;
    }
    // The library's own headers say `string` inside `std`.
    if matches!(base.as_str(), "string" | "string_view" | "wstring" | "u16string" | "u16string_view" | "wstring_view") {
        return map_basic(&format!("std::{base}"), ctx);
    }
    if let Some(path) = super::library::of_type(&base, ctx) {
        return path;
    }
    // The library has no Rust module, so what comes from it is one flat name.
    if base.contains("(lambda at ") || (base.contains('<') && base.trim_start_matches("::").starts_with("std::")) {
        return mangle_template_type(&base);
    }
    if ctx.body && ctx.known.places.project && base.chars().all(|c| c.is_alphanumeric() || c == '_') && !base.is_empty() {
        return "_".into();
    }
    // `a::Box<int>::Part` -> `a::Box_int::Part`, as `templates::spec_name` calls it.
    split_top(&base, "::")
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !matches!(*s, "(anonymous namespace)" | "(anonymous)"))
        .map(|s| if s.chars().all(|c| c.is_alphanumeric() || c == '_') { ident(s) } else { mangle_template_type(s) })
        .collect::<Vec<_>>()
        .join("::")
}

/// Splits where no bracket is open.
pub fn split_top<'t>(text: &'t str, by: &str) -> Vec<&'t str> {
    let (mut depth, mut from, mut out, mut at) = (0i32, 0, Vec::new(), 0);
    while at < text.len() {
        if depth == 0 && text[at..].starts_with(by) {
            out.push(&text[from..at]);
            at += by.len();
            from = at;
            continue;
        }
        let c = text[at..].chars().next().unwrap_or(' ');
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' if text[..at].ends_with('-') => {}
            '>' | ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        at += c.len_utf8();
    }
    out.push(&text[from..]);
    out
}

/// Where the first `[` stands that is not inside the arguments of a template.
fn bracket(t: &str) -> Option<usize> {
    let mut depth = 0i32;
    t.char_indices().find(|(_, c)| {
        match c { '<' => depth += 1, '>' => depth -= 1, _ => {} }
        *c == '[' && depth == 0
    }).map(|(i, _)| i)
}

/// `(A, B)`, and `(A,)` for one.
pub fn tuple(parts: &[String]) -> String {
    if let [one] = parts { format!("({one},)") } else { format!("({})", parts.join(", ")) }
}

/// True when `name` stands in `text` by itself, not as a part of `name_s`.
pub fn has_word(text: &str, name: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    !name.is_empty() && text.match_indices(name).any(|(i, _)| !text[..i].ends_with(part) && !text[i + name.len()..].starts_with(part))
}

/// The parts of a `std::pair` or a `std::tuple`.
pub fn parts(ty: &str) -> Option<Vec<&str>> {
    let found: Vec<&str> = split_top(ty.strip_prefix('(')?.strip_suffix(')')?, ",").into_iter().map(str::trim).filter(|p| !p.is_empty()).collect();
    (!found.is_empty()).then_some(found)
}

/// `std::span<T>`, which is copied like the pointer and the length that it is.
pub fn is_span(ty: &str) -> bool {
    ty.strip_prefix("*const [").or_else(|| ty.strip_prefix("*mut [")).and_then(|t| t.strip_suffix(']')).is_some_and(|t| split_top(t, ";").len() == 1)
}

/// `R (*)(A, B)`, `T (&)[4]`: what stands in the brackets in the middle, and what is around them.
fn around(t: &str) -> Option<(&str, &str, &str)> {
    let from = ["(*", "(&"].iter().filter_map(|m| t.find(m)).min()?;
    if t[..from].matches('<').count() != t[..from].matches('>').count() {
        return None; // inside the arguments of a template
    }
    let to = from + t[from..].find(')')?;
    let mark = t[from + 1..to].trim();
    let rest = t[to + 1..].trim();
    let simple = mark.split(|c: char| c.is_whitespace() || matches!(c, '*' | '&')).all(|w| matches!(w, "" | "const" | "__restrict"));
    (simple && rest.starts_with(['(', '['])).then(|| (t[..from].trim(), mark, rest))
}

/// Clang gives a record without a name as `(unnamed struct at C:\\x\\y.h:4:15)`.
pub fn unnamed_type(raw: &str) -> Option<String> {
    let from = raw.find("(anonymous ").or_else(|| raw.find("(unnamed "))?;
    if raw[from..].split_once(" at ")?.0.ends_with("enum") {
        return Some("i32".into());
    }
    unnamed_place(raw)
}

/// The name that a type without one gets from the place where it stands.
fn unnamed_place(raw: &str) -> Option<String> {
    let from = raw.find("(anonymous ").or_else(|| raw.find("(unnamed "))?;
    let place = raw[from..].split_once(" at ")?.1;
    let place = &place[..place.rfind(')')?];
    let file = place.rsplit(['/', '\\']).next().unwrap_or(place);
    Some(crate::types::plain_name(&format!("Anon_{file}")))
}

pub fn mangle_template_type(raw: &str) -> String {
    // Clang embeds the absolute source path in every lambda type.
    if let Some((prefix, location)) = raw.split_once("(lambda at ")
        && let Some((location, suffix)) = location.split_once(')')
    {
        let file = location.rsplit(['/', '\\']).next().unwrap_or(location);
        return mangle_template_type(&format!("{prefix}lambda_{file}_{suffix}"));
    }
    // So does the name of a type that has none.
    if let Some(from) = raw.find("(unnamed ") && let Some((_, location)) = raw[from..].split_once(" at ") && let Some((location, suffix)) = location.split_once(')') {
        let file = location.rsplit(['/', '\\']).next().unwrap_or(location);
        return mangle_template_type(&format!("{}unnamed_{file}_{suffix}", &raw[..from]));
    }
    // `Box<T*>` is another one than `Box<T>`.
    raw.replace("&&", " rref ").replace('*', " ptr ").replace('&', " ref ").chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .split('_')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// `R (*[3])(A)` and `R (T::*const[3])(A)`: what one place holds, and how many there are of it.
fn table_of_calls(t: &str) -> Option<(String, Vec<u64>)> {
    let (star, _) = t.match_indices('*').find(|(i, _)| {
        t[i + 1..].trim_start().trim_start_matches("const").trim_start().starts_with('[')
    })?;
    let from = star + t[star..].find('[')?;
    let to = from + t[from..].find(")(")?;
    let lengths = t[from..to].split('[').skip(1).map(|n| n.trim().strip_suffix(']')?.trim_end_matches(|c: char| c.is_alphabetic()).parse().ok()).collect::<Option<Vec<_>>>()?;
    Some((format!("{}*{}", &t[..star], &t[to..]), lengths))
}

/// `R (T::*)(A)`: a pointer to a method takes the object first.
fn member_pointer(t: &str, ctx: &Ctx<'_>) -> Option<String> {
    let mark = t.find("::*)")?;
    let open = t[..mark].char_indices().rev().scan(0i32, |depth, (i, c)| {
        match c { ')' | '>' => *depth += 1, '(' | '<' => *depth -= 1, _ => {} }
        Some((i, *depth))
    }).find(|(_, depth)| *depth < 0)?.0;
    let class = map_basic(&t[open + 1..mark], ctx);
    let rest = t[mark + 4..].trim().trim_end_matches("noexcept").trim();
    let (rest, fixed) = match rest.strip_suffix("const") { Some(r) => (r.trim(), true), None => (rest, false) };
    let given = rest.strip_prefix('(')?.strip_suffix(')')?;
    let mut all = vec![format!("&{}{class}", if fixed { "" } else { "mut " })];
    all.extend(split_top(given, ",").into_iter().map(str::trim).filter(|g| !g.is_empty() && *g != "void").map(|g| map_held(g, ctx)));
    let result = map_held(&t[..open], ctx);
    Some(format!("Option<fn({}){}>", all.join(", "), if result == "()" { String::new() } else { format!(" -> {result}") }))
}

/// True for a method that does not change its object: `int () const noexcept`.
pub fn keeps(method: crate::ast::N<'_>) -> bool {
    let ty = &*tidy(method.plain_type());
    method.is_const || ty.split(") -> ").next().unwrap_or(ty).rsplit_once(')').map_or(ty.contains(") const"), |(_, after)| after.contains("const"))
}

/// `R (A, B)` without a pointer to it.
pub fn function_type(ty: &str) -> bool {
    let t = tidy(ty);
    let t = t.trim().trim_end_matches("noexcept").trim();
    let Some(open) = t.find(" (") else { return false };
    let before = &t[..open];
    t.ends_with(')') && !t.contains("(lambda at") && !t.contains("(unnamed ") && !t.contains("(anonymous ") && !t.contains(" at ")
        && before.matches('<').count() == before.matches('>').count() && !t[open + 2..].starts_with(['*', '&']) && !t.contains("::*)")
}

/// True for a pointer to a function or a method.
pub fn is_call(ty: &str) -> bool {
    ty.starts_with("Option<fn(")
}

/// `V<decltype(float{} + float{})>`: Clang says elsewhere what that is.
fn deduced(raw: &str, ctx: &Ctx<'_>) -> Option<String> {
    if !raw.contains("decltype(") {
        return None;
    }
    let bare = raw.trim().trim_start_matches("const ");
    let of = bare.trim_end_matches(['*', '&', ' ']);
    ctx.known.places.sugar(of).map(|is| format!("{}{is}{}", &raw.trim()[..raw.trim().len() - bare.len()], &bare[of.len()..]))
}

pub fn map_basic(raw: &str, ctx: &Ctx<'_>) -> String {
    if let Some(is) = deduced(raw, ctx) {
        return map_basic(&is, ctx);
    }
    let tidy = tidy(raw);
    let t = tidy.trim();
    if let Some(at) = t.find("sizeof...(") && let Some(end) = t[at..].find(')') && let Some(count) = ctx.pack {
        return map_basic(&format!("{}{count}{}", &t[..at], &t[at + end + 1..]), ctx);
    }
    if let Some((one, lengths)) = table_of_calls(t) {
        return lengths.iter().rev().fold(map_basic(&one, ctx), |ty, n| format!("[{ty}; {n}]"));
    }
    // One that a template passes on: `void (T::*&&)()`.
    if t.contains("::*&&)") {
        return map_basic(&t.replace("::*&&)", "::*)"), ctx);
    }
    if t.contains("::*)") && let Some(pointer) = member_pointer(t, ctx) {
        return pointer;
    }
    // What a lambda is as a pointer to a function: `auto (*)(int) -> int`.
    if let Some(call) = t.strip_prefix("auto (*)") && let Some((given, result)) = call.rsplit_once(" -> ") && given.ends_with([')', 't']) {
        return map_basic(&format!("{result} (*){given}"), ctx);
    }
    if let Some((result, mark, rest)) = around(t) {
        if rest.starts_with('[') {
            let inner = map_basic(&format!("{result}{rest}"), ctx);
            let is_c = is_fixed(result);
            return match (mark.starts_with('*'), is_c) {
                (true, true) => format!("*const {inner}"),
                (true, false) => format!("*mut {inner}"),
                (false, true) => format!("&{inner}"),
                (false, false) => format!("&mut {inner}"),
            };
        }
        let given = rest.trim_end_matches("noexcept").trim();
        if let Some(given) = given.strip_prefix('(').and_then(|g| g.strip_suffix(')')) {
            let given: Vec<_> = split_top(given, ",").into_iter().map(str::trim)
                .filter(|g| !g.is_empty() && !matches!(*g, "void" | "...")).map(|g| map_held(g, ctx)).collect();
            let result = map_held(result, ctx);
            return format!("Option<fn({}){}>", given.join(", "), if result == "()" { String::new() } else { format!(" -> {result}") });
        }
    }
    // `R (A, B)`: the function itself, which only ever stands behind a pointer.
    if function_type(t) && let Some((result, given)) = crate::compare_cpp::split_fn_signature(t) {
        return map_basic(&format!("{result} (*)({})", given.join(", ")), ctx);
    }
    // A qualifier after the final '*' applies to the pointer binding,
    // independently of constness of the pointee.
    if let Some((pointee, qualifiers)) = t.rsplit_once('*')
        && !qualifiers.is_empty()
        && qualifiers.split_whitespace().all(|q| matches!(q, "const" | "volatile" | "__restrict" | "restrict"))
    {
        return map_basic(&format!("{pointee}*"), ctx);
    }
    if let Some(inner) = t.strip_suffix("&&").map(str::trim) {
        return format!("&mut {}", map_basic(inner, ctx));
    }
    if let Some(inner) = t.strip_suffix('&').map(str::trim) {
        let is_c = is_const_qualified(inner);
        let mapped = map_basic(inner, ctx);
        return if is_c { format!("&{mapped}") } else { format!("&mut {mapped}") };
    }
    if let Some(inner) = t.strip_suffix('*').map(str::trim) {
        let is_c = is_fixed(inner);
        let mapped = map_basic(inner, ctx);
        if is_call(&mapped) && !inner.contains("(*") && !inner.contains("::*)") {
            return mapped;
        }
        return if is_c { format!("*const {mapped}") } else { format!("*mut {mapped}") };
    }
    match strip_cv(t).as_str() {
        "void" => "()".into(),
        "bool" | "_Bool" => "bool".into(),
        "char16_t" => "u16".into(),
        "char32_t" => "u32".into(),
        "char8_t" => "u8".into(),
        "wchar_t" => "u16".into(),
        "char" | "signed char" | "int8_t" | "std::int8_t" => "i8".into(),
        "unsigned char" | "uint8_t" | "std::uint8_t" | "std::byte" => "u8".into(),
        "short" | "short int" | "signed short" | "int16_t" | "std::int16_t" => "i16".into(),
        "unsigned short" | "unsigned short int" | "uint16_t" | "std::uint16_t" => "u16".into(),
        "int" | "signed" | "signed int" | "int32_t" | "std::int32_t" => "i32".into(),
        "unsigned" | "unsigned int" | "uint32_t" | "std::uint32_t" => "u32".into(),
        "long" | "long int" | "signed long" => "i32".into(),
        "unsigned long" | "unsigned long int" => "u32".into(),
        "long long" | "long long int" | "signed long long" | "int64_t" | "std::int64_t" => "i64".into(),
        "unsigned long long" | "unsigned long long int" | "uint64_t" | "std::uint64_t" | "size_t" | "std::size_t" => "u64".into(),
        "ptrdiff_t" | "std::ptrdiff_t" | "ssize_t" | "intptr_t" | "std::intptr_t" => "i64".into(),
        "uintptr_t" | "std::uintptr_t" => "u64".into(),
        "float" => "f32".into(),
        "_Float16" | "__fp16" if ctx.known.places.project => ctx.own("CppHalf"),
        "double" => "f64".into(),
        "std::string" | "std::basic_string<char>" => "String".into(),
        "std::string_view" | "std::basic_string_view<char>" => "&'static str".into(),
        // Boost only gives these numbers a type of their own.
        "collection_size_type" | "boost::serialization::collection_size_type" => "u64".into(),
        "item_version_type" | "boost::serialization::item_version_type" => "u32".into(),
        "std::nullptr_t" | "nullptr_t" => "*mut ()".into(),
        "auto" => "_".into(),
        _ => clean_type_name(t, ctx),
    }
}

pub fn map_cpp_type(raw: &str, ctx: &Ctx<'_>) -> String {
    map_basic(raw, ctx)
}

/// `T&` as a pointer. A reference that is kept or given back has no end that Rust could know,
/// and two parameters may mean the same place, which `&mut` forbids. So every one is a pointer.
pub fn held(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.starts_with("(lambda at ") || t.starts_with("const (lambda at ") {
        return None; // its type has no name
    }
    // `char (&)[33]`: the whole table.
    if t.ends_with(']') && let Some(at) = bracket(t) && let Some(of) = t[..at].strip_suffix("(&)").or_else(|| t[..at].strip_suffix("(&&)"))
        .or_else(|| t[..at].strip_suffix('&')) { // so Clang writes it for `auto& [a, b]`
        return Some(format!("{} (*){}", of.trim(), &t[at..]));
    }
    t.strip_suffix("&&").or_else(|| t.strip_suffix('&')).map(|inner| format!("{}*", inner.trim()))
}

/// The type of a field, a variable, a parameter or a result.
pub fn map_held(raw: &str, ctx: &Ctx<'_>) -> String {
    // A lambda never changes itself, so a reference to one is as good as one more of it.
    let raw = if raw.contains("(lambda at ") && raw.trim_start_matches("const ").starts_with('(') { raw.trim_end_matches(['&', ' ']) } else { raw };
    map_basic(held(raw).as_deref().unwrap_or(raw), ctx)
}

/// `std::vector<T>::iterator` and its like walk over places that lie next to each other: pointers.
pub fn iterator(base: &str) -> Option<String> {
    let name = base.strip_prefix("std::")?;
    let (name, rest) = name.split_once('<')?;
    let inner = rest.strip_suffix('>')?;
    let elem = |of: &str| -> Option<String> {
        let from = of.find("_Simple_types<")? + "_Simple_types<".len();
        let mut depth = 1;
        let end = of[from..].char_indices().find(|(_, c)| { match c { '<' => depth += 1, '>' => depth -= 1, _ => {} } depth == 0 })?.0;
        Some(of[from..from + end].trim().to_owned())
    };
    Some(match name {
        "_Vector_iterator" | "_String_iterator" => format!("{}*", elem(inner)?),
        "_Vector_const_iterator" | "_String_const_iterator" => match elem(inner)? {
            of if of.ends_with('*') => format!("{of} const *"), // the pointers stay, not what they lead to
            of => format!("const {of}*"),
        },
        "_Array_iterator" => format!("{}*", split_top(inner, ",").first()?.trim()),
        "_Array_const_iterator" => format!("const {}*", split_top(inner, ",").first()?.trim()),
        "_String_view_iterator" => format!("const {}*", split_top(inner, ",").first()?.trim().strip_prefix("std::char_traits<").or_else(|| inner.trim().strip_prefix("char_traits<"))?.strip_suffix('>')?),
        "_Span_iterator" => format!("{}*", inner.trim()),
        "__wrap_iter" => inner.trim().to_owned(),
        _ => return None,
    })
}

pub fn default_value_for(rust_ty: &str) -> String {
    match rust_ty {
        "bool" => "false".into(),
        "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "isize" | "usize" => "0".into(),
        "f32" | "f64" => "0.0".into(),
        "String" => "String::new()".into(),
        "()" => "()".into(),
        t if is_span(t) && t.starts_with("*mut ") => "std::ptr::slice_from_raw_parts_mut(std::ptr::null_mut(), 0)".into(),
        t if is_span(t) => "std::ptr::slice_from_raw_parts(std::ptr::null(), 0)".into(),
        t if t.starts_with("*const ") => "std::ptr::null()".into(),
        t if t.starts_with("*mut ") => "std::ptr::null_mut()".into(),
        t if t.starts_with("Option<") => "None".into(),
        t if t.starts_with("Vec<") => "Vec::new()".into(),
        // `Default` knows tables of at most 32 places.
        t if t.starts_with('[') => match t[1..].strip_suffix(']').and_then(|t| t.rsplit_once(';')) {
            Some((elem, places)) => {
                let (elem, places) = (elem.trim(), places.trim());
                let value = default_value_for(elem);
                if super::known::is_plain(elem) { format!("[{value}; {places}]") } else { format!("std::array::from_fn(|_| {value})") }
            }
            None => "Default::default()".into(),
        },
        t => match parts(t) {
            Some(of) => tuple(&of.into_iter().map(default_value_for).collect::<Vec<_>>()),
            None => "Default::default()".into(),
        },
    }
}
