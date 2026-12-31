//! Types of other libraries that do what one of the standard library does. They get its name in the whole tree, so that
//! everything that knows the standard one knows them too.
use crate::ast::{self, N};
use bumpalo::Bump;
use std::collections::{HashMap, HashSet};

/// The name before its arguments, the standard one, and how many of the arguments that one has.
const SAME: [(&str, &str, usize); 9] = [
    ("boost::optional", "std::optional", 1),
    ("boost::optional_ns::optional", "std::optional", 1),
    ("boost::container::small_vector", "std::vector", 1),
    ("boost::container::small_vector_base", "std::vector", 1),
    ("boost::container::static_vector", "std::vector", 1),
    ("boost::container::vector", "std::vector", 1),
    ("boost::container::flat_set", "std::set", 1),
    ("boost::container::flat_map", "std::map", 2),
    ("boost::container::deque", "std::deque", 1),
];

/// What the flat sets and maps hold that stand in `ty`. Their places have the same type as those of a plain row.
fn flats(ty: &str, out: &mut HashSet<String>) {
    for (name, pairs) in [("boost::container::flat_set<", false), ("boost::container::flat_map<", true)] {
        for (at, _) in ty.match_indices(name) {
            let rest = &ty[at + name.len() - 1..];
            let Some(end) = closing(rest) else { continue };
            let args = super::types::split_top(&rest[1..end], ",");
            if let [first, second, ..] = args.as_slice() && pairs {
                out.insert(format!("std::pair<{}, {}>", first.trim(), second.trim()));
            } else if let Some(first) = args.first().filter(|_| !pairs) {
                out.insert(first.trim().to_owned());
            }
        }
    }
}

/// The type with the standard names. None when nothing changes.
pub fn alike(ty: &str, flat: &HashSet<String>) -> Option<String> {
    if !ty.contains("boost::") {
        return None;
    }
    let (mut out, mut at, mut other) = (String::new(), 0, false);
    while at < ty.len() {
        let rest = &ty[at..];
        let begins = !ty[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == ':');
        let hit = SAME.iter().find(|(name, ..)| begins && rest.strip_prefix(name).is_some_and(|r| r.starts_with('<')));
        if let Some((name, new, takes)) = hit && let Some(end) = closing(&rest[name.len()..]) {
            let args = super::types::split_top(&rest[name.len() + 1..name.len() + end], ",");
            let args: Vec<String> = args.iter().take(*takes).map(|a| alike(a.trim(), flat).unwrap_or_else(|| a.trim().to_owned())).collect();
            out.push_str(&format!("{new}<{}>", args.join(", ")));
            at += name.len() + end + 1;
            other = true;
        } else if begins && let Some(from) = rest.strip_prefix("boost::container::vec_iterator") && let Some(end) = closing(from)
            && let [of, fixed] = super::types::split_top(&from[1..end], ",").as_slice() && let Some(of) = of.trim().strip_suffix('*').map(str::trim) {
            let said = alike(of, flat).unwrap_or_else(|| of.to_owned());
            out.push_str(&if flat.contains(of) { format!("std::_Tree_iterator<std::_Tree_val<std::_Tree_simple_types<{said}>>>") } else if fixed.trim() == "true" { format!("const {said} *") } else { format!("{said} *") });
            at += rest.len() - from.len() + end + 1;
            other = true;
        } else if begins && rest.starts_with("boost::none_t") {
            out.push_str("std::nullopt_t");
            at += "boost::none_t".len();
            other = true;
        } else {
            let c = rest.chars().next().unwrap_or(' ');
            out.push(c);
            at += c.len_utf8();
        }
    }
    other.then_some(out)
}

/// Where the `>` stands that belongs to the `<` at the start.
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in text.char_indices() {
        match c {
            '<' => depth += 1,
            '>' if !text[..i].ends_with('-') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The tree with those names in all its types.
pub fn named_alike<'a>(tree: N<'a>, arena: &'a Bump) -> N<'a> {
    let mut said: HashMap<&'a str, &'a str> = HashMap::new();
    let mut flat = HashSet::new();
    for t in ast::walk(tree).flat_map(|n| [Some(n.qual), n.desugared]).flatten().filter(|t| t.contains("boost::container::flat_")) {
        flats(t, &mut flat);
    }
    for n in ast::walk(tree) {
        for t in [Some(n.qual), n.desugared].into_iter().flatten().filter(|t| t.contains("boost::")) {
            if !said.contains_key(t) && let Some(new) = alike(t, &flat) {
                said.insert(t, arena.alloc_str(&new));
            }
        }
    }
    if said.is_empty() { tree } else { changed(tree, &said, arena).unwrap_or(tree) }
}

/// What a project writes itself into `std` for compilers that do not have it. `waits.rs` has it for all.
const OWN_THREADS: [&str; 6] = ["stop_token", "stop_source", "stop_callback", "jthread", "nostopstate_t", "polyfill"];

/// The tree without those.
pub fn without_own_threads<'a>(tree: N<'a>, project: &dyn Fn(&str) -> bool, arena: &'a Bump) -> N<'a> {
    let goes = |n: N<'a>| n.kind.ends_with("Decl") && project(n.loc.file)
        && OWN_THREADS.contains(&n.name().trim_start_matches("<deduction guide for ").trim_end_matches('>'));
    let mut other = false;
    let kids: Vec<N<'a>> = tree.inner().iter().map(|n| {
        if n.kind != "NamespaceDecl" || n.name() != "std" || !n.inner().iter().any(|k| goes(k)) {
            return *n;
        }
        other = true;
        let left: Vec<N<'a>> = n.inner().iter().copied().filter(|k| !goes(k)).collect();
        let parts: Vec<(&'a str, &[N<'a>])> = n.names.iter().map(|(name, _, _)| (*name, if *name == "inner" { left.as_slice() } else { n.part(name) })).collect();
        &*arena.alloc(n.with(arena, &parts))
    }).collect();
    if !other {
        return tree;
    }
    let parts: Vec<(&'a str, &[N<'a>])> = tree.names.iter().map(|(name, _, _)| (*name, if *name == "inner" { kids.as_slice() } else { tree.part(name) })).collect();
    arena.alloc(tree.with(arena, &parts))
}

/// Names that a library gives to its own types. Clang does not work them out behind a pointer or a reference.
const INNER: [&str; 7] = ["value_type", "const_iterator", "iterator", "const_reverse_iterator", "reverse_iterator", "element_type", "mapped_type"];

/// Where one of those stands alone in a type that Clang did not work out.
fn inner_name(n: N<'_>) -> Option<(usize, &'static str)> {
    if n.desugared.is_some() || n.qual.is_empty() || n.qual.contains(['<', '(']) {
        return None;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == ':';
    INNER.iter().find_map(|name| {
        let at = n.qual.find(name)?;
        (!n.qual[..at].ends_with(word) && !n.qual[at + name.len()..].starts_with(word)).then_some((at, *name))
    })
}

/// What a pointer, reference or `const` thing is of.
fn core(ty: &str) -> &str {
    let mut ty = ty.trim();
    loop {
        let next = ty.trim_end_matches(['&', '*', ' ']);
        let next = next.strip_suffix(" const").or_else(|| next.strip_suffix("*const")).unwrap_or(next).trim_start_matches("const ").trim();
        if next == ty { return ty }
        ty = next;
    }
}

/// The first argument of the type of a container, `last` for the last one.
fn held(ty: &str, name: &str) -> Option<String> {
    let ty = core(ty);
    let letters = match ty.trim_start_matches("std::") {
        "string" | "string_view" => Some("char"), "u16string" | "u16string_view" => Some("char16_t"), "u32string" => Some("char32_t"), "wstring" | "wstring_view" => Some("wchar_t"),
        _ => None,
    };
    if let Some(letters) = letters.filter(|_| name == "value_type") {
        return Some(letters.to_owned());
    }
    let args = super::types::split_top(ty.split_once('<')?.1.strip_suffix('>')?, ",");
    match name {
        "value_type" if !ty.contains("map<") => args.first(),
        "element_type" => args.first(),
        "mapped_type" => args.get(1),
        _ => None,
    }.map(|t| t.trim().trim_start_matches("const ").to_owned())
}

/// What `name` stands for, where `value_type *` is written and `int **` is meant.
fn within(written: &str, meant: &str, name: &str) -> String {
    let around = written.find(name).map_or("", |at| &written[at + name.len()..]);
    let mut is = meant.trim();
    for mark in around.chars().rev().filter(|c| matches!(c, '*' | '&')) {
        is = is.trim_end_matches("const").trim_end().strip_suffix(mark).unwrap_or(is).trim_end();
    }
    if is.ends_with("*const") { is.trim_end_matches("const").to_owned() } else { is.trim_start_matches(if is.ends_with('*') { "\0" } else { "const " }).to_owned() }
}

/// The tree with those types worked out from where they come from.
pub fn worked_out<'a>(tree: N<'a>, arena: &'a Bump) -> N<'a> {
    if !ast::walk(tree).any(|n| inner_name(n).is_some()) {
        return tree;
    }
    with_inner(tree, &mut HashMap::new(), arena).unwrap_or(tree)
}

fn with_inner<'a>(n: N<'a>, variables: &mut HashMap<&'a str, &'a str>, arena: &'a Bump) -> Option<N<'a>> {
    let mut other = false;
    let mut parts: Vec<(&'a str, Vec<N<'a>>)> = Vec::new();
    for (name, _, _) in n.names {
        parts.push((name, n.part(name).iter().map(|k| with_inner(k, variables, arena).inspect(|_| other = true).unwrap_or(k)).collect()));
    }
    let mut qual = n.qual;
    if let Some((at, name)) = inner_name(n) {
        let kids = parts.iter().find(|p| p.0 == "inner").map_or(&[][..], |p| p.1.as_slice());
        let object = kids.first().filter(|k| n.kind == "CXXMemberCallExpr" && k.kind == "MemberExpr").and_then(|k| k.inner().first());
        let is = if n.kind == "DeclRefExpr" {
            n.refers().and_then(|r| variables.get(r.id)).map(|t| (*t).to_owned())
        } else {
            object.and_then(|o| held(o.plain_type(), name)).or_else(|| kids.iter().find(|k| k.qual.contains(name) && k.desugared.is_some()).map(|k| within(k.qual, k.plain_type(), name)))
                // One that was worked out just before.
                .or_else(|| kids.iter().zip(n.inner()).find(|(new, old)| inner_name(old).is_some() && new.qual != old.qual).map(|(new, old)| within(old.qual, new.qual, name)))
        };
        if let Some(is) = is.filter(|t| !t.is_empty()) {
            // `const value_type` is `T *const` when it is a pointer.
            let (before, after) = (&n.qual[..at], &n.qual[at + name.len()..]);
            qual = arena.alloc_str(&if is.ends_with('*') && before.trim() == "const" { format!("{is}const{after}") } else { format!("{before}{is}{after}") });
            if n.kind.ends_with("VarDecl") {
                variables.insert(n.id, arena.alloc_str(&is));
            }
            other = true;
        }
    }
    if !other {
        return None;
    }
    let parts: Vec<(&'a str, &[N<'a>])> = parts.iter().map(|(name, kids)| (*name, kids.as_slice())).collect();
    let mut new = n.with(arena, &parts);
    new.qual = qual;
    Some(arena.alloc(new))
}

fn changed<'a>(n: N<'a>, said: &HashMap<&'a str, &'a str>, arena: &'a Bump) -> Option<N<'a>> {
    let (qual, plain) = (said.get(n.qual), n.desugared.and_then(|t| said.get(t)));
    let mut other = qual.is_some() || plain.is_some();
    let mut parts: Vec<(&'a str, Vec<N<'a>>)> = Vec::new();
    for (name, _, _) in n.names {
        parts.push((name, n.part(name).iter().map(|k| changed(k, said, arena).inspect(|_| other = true).unwrap_or(k)).collect()));
    }
    if !other {
        return None;
    }
    let parts: Vec<(&'a str, &[N<'a>])> = parts.iter().map(|(name, kids)| (*name, kids.as_slice())).collect();
    let mut new = n.with(arena, &parts);
    new.qual = qual.copied().unwrap_or(n.qual);
    new.desugared = plain.copied().or(n.desugared);
    Some(arena.alloc(new))
}

#[test]
fn library_types_get_the_standard_name() {
    let flat = HashSet::from(["std::pair<int, A>".to_owned()]);
    let to = |t: &str| alike(t, &flat).unwrap_or_default();
    assert_eq!(to("const boost::optional<Service::APT::MessageParameter> &"), "const std::optional<Service::APT::MessageParameter> &");
    assert_eq!(to("boost::container::small_vector<std::pair<int, u8>, 8, void, void>::iterator"), "std::vector<std::pair<int, u8>>::iterator");
    assert_eq!(to("std::map<int, boost::container::static_vector<boost::optional<A>, 4>>"), "std::map<int, std::vector<std::optional<A>>>");
    assert_eq!(to("boost::container::flat_map<int, A, std::less<int>, void>"), "std::map<int, A>");
    assert_eq!(to("boost::container::vec_iterator<A *, true>"), "const A *");
    assert!(to("boost::container::vec_iterator<std::pair<int, A> *, false>").starts_with("std::_Tree_iterator<"));
    assert_eq!(to("boost::none_t"), "std::nullopt_t");
    assert!(alike("boost::icl::interval<int>", &flat).is_none() && alike("myboost::optional<int>", &flat).is_none());
}
