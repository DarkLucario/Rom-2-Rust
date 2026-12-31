//! C++ expression lowering for `draft_cpp`.
use super::{Ctx, templates, types, known};
use crate::ast::N;
use crate::types::ident;

/// Extracts a compile-time integer constant from an `EnumConstantDecl`.
pub fn enum_const_val(node: N<'_>) -> Option<i128> {
    if let Some(v) = node.number() {
        return Some(v);
    }
    for k in node.inner() {
        if let Some(v) = k.number() {
            return Some(v);
        }
        if let Some(v) = enum_const_val(k) {
            return Some(v);
        }
    }
    None
}

/// Integers whose arithmetic wraps in C++. The two small signed ones are calculated
/// as `int` and cut off when stored. Overflow of `int` itself has no meaning in C++,
/// so there the plain operators stay.
const WRAPS: [&str; 7] = ["u8", "u16", "u32", "u64", "usize", "i8", "i16"];

/// What a pointer points to and whether it may be changed. None for everything else.
pub fn pointee(ty: &str) -> Option<(&str, bool)> {
    ty.strip_prefix("*const ").map(|t| (t, false)).or_else(|| ty.strip_prefix("*mut ").map(|t| (t, true)))
}

/// The expression under brackets and casts that change nothing.
pub fn bare(mut node: N<'_>) -> N<'_> {
    while matches!(node.kind, "ParenExpr" | "ImplicitCastExpr" | "ConstantExpr" | "ExprWithCleanups" | "MaterializeTemporaryExpr" | "CXXBindTemporaryExpr" | "PredefinedExpr")
        && let [inner] = node.inner()
    {
        node = inner;
    }
    node
}

/// `{a, b}` as a table.
pub fn listed<'a>(list: &N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    draft_expr(list.inner().first().ok_or("empty CXXStdInitializerListExpr")?, ctx)
}

/// The address of a place, for a reference of type `ty`.
pub fn address(place: &str, ty: &str) -> String {
    let fixed = types::is_fixed(ty.trim().trim_end_matches('&'));
    // The place behind a pointer has that pointer as its address.
    if let Some(p) = place.strip_prefix("(*").and_then(|p| p.strip_suffix(')')) && p.chars().all(|c| c.is_alphanumeric() || c == '_') && p != "self" {
        return p.to_owned();
    }
    let raw = if fixed { "const" } else { "mut" };
    // `{ a = b; a }`: the place is the last thing in it.
    if let Some(inner) = place.strip_prefix("{ ").and_then(|p| p.strip_suffix(" }")) && let Some((first, last)) = inner.rsplit_once("; ")
        && [first, last].iter().all(|p| p.matches(['{', '(']).count() == p.matches(['}', ')']).count()) {
        return format!("{{ {first}; {} }}", address(last, ty));
    }
    // What a function gives has no place of its own. It lives until the statement is done, as in C++.
    if place.ends_with(')') && (place.starts_with(|c: char| c.is_alphabetic()) || place.starts_with("(unsafe ")) {
        return format!("(&{}{place} as *{raw} _)", if fixed { "" } else { "mut " });
    }
    format!("(&raw {raw} {place})")
}

/// What stands before the dot in `base.x` or `base->x`.
pub fn object<'a>(base: N<'a>, arrow: bool, ctx: &mut Ctx<'a>) -> Result<String, String> {
    if arrow && bare(base).kind == "CXXThisExpr" && !crate::ast::walk(base).any(|k| k.cast.ends_with("DerivedToBase")) {
        return Ok(ctx.me.to_owned());
    }
    let at = draft_expr(base, ctx)?;
    Ok(if arrow { format!("(*{at})") } else { at })
}

/// The node under casts that keep the value category.
fn without_casts(mut node: N<'_>) -> N<'_> {
    while matches!(node.kind, "ParenExpr" | "ImplicitCastExpr" | "ExprWithCleanups") && let [inner] = node.inner() {
        node = inner;
    }
    node
}

/// True for a value that is made here and has no place of its own.
pub fn is_made(node: N<'_>) -> bool {
    let n = without_casts(node);
    n.kind == "MemberExpr" && !n.arrow && n.inner().first().is_some_and(|b| is_made(*b)) || n.kind == "MaterializeTemporaryExpr" || n.category == "prvalue" || node.category == "prvalue" || n.kind == "CXXDefaultArgExpr"
}

/// `self.all[self.find(x)]`: Rust borrows the table before it asks for the index, so that comes first.
pub fn first_the_index<'a>(table: N<'a>, idx: &str, ctx: &mut Ctx<'a>) -> Option<Result<String, String>> {
    let calls = idx.match_indices("self.").any(|(i, _)| {
        let rest = idx[i + 5..].trim_start_matches(|c: char| c.is_alphanumeric() || c == '_');
        rest.starts_with('(')
    });
    if !calls || ctx.current_method_const || !ctx.known.places.project {
        return None;
    }
    let table = if table.cast == "ArrayToPointerDecay" { *table.inner().first()? } else { table };
    if types::map_cpp_type(table.plain_type(), ctx).starts_with('*') {
        return None;
    }
    let all = draft_expr(table, ctx);
    if all.as_ref().is_ok_and(|a| !a.trim_start_matches('(').starts_with("self.")) {
        return None;
    }
    Some(all.map(|all| format!("(*{{ let __i = ({idx}) as usize; &mut {all}[__i] }})")))
}

/// A text that stands there, or one of several.
fn is_text(node: N<'_>) -> bool {
    let n = bare(node);
    n.kind == "StringLiteral" || n.kind == "ConditionalOperator" && n.category == "lvalue" && n.inner().iter().skip(1).all(|k| is_text(*k))
}

/// The variable that a constructor copies.
pub fn copied(node: N<'_>) -> Option<N<'_>> {
    let mut at = node;
    while matches!(at.kind, "ExprWithCleanups" | "CXXConstructExpr" | "ImplicitCastExpr" | "ParenExpr") && let [inner] = at.inner() {
        at = *inner;
    }
    (at.kind == "DeclRefExpr" && node.kind == "CXXConstructExpr").then_some(at)
}

/// True for `std::move(x)`.
pub fn is_moved(node: N<'_>) -> bool {
    without_casts(node).category == "xvalue"
}

/// A part of an object that a library defines. Nothing is known about where it stands: only the type is right.
fn inside_library<'a>(start: String, of: N<'a>, to: &str, ctx: &Ctx<'a>) -> String {
    let from = types::map_cpp_type(&types::strip_cv(of.plain_type().trim_end_matches(['&', ' '])), ctx);
    if from == to || !to.contains(super::library::MODULE) {
        start
    } else if pointee(to).is_some() {
        format!("(({start}) as {to})")
    } else if is_made(of) {
        format!("(*((&({start}) as *const {from}) as *const {to})).clone()")
    } else {
        format!("(*((&raw const {start}) as *mut {to}))")
    }
}

/// A pointer to a method of a base class, for an object of the class itself. The same function
/// takes both, as long as the part stands at the start of the whole.
fn method_pointer<'a>(node: N<'a>, of: N<'a>, expr: &str, ctx: &Ctx<'a>) -> Result<String, String> {
    let class = |t: &str| {
        let t = &t[..t.find("::*)")?];
        let open = t.char_indices().rev().scan(0i32, |depth, (i, c)| {
            match c { ')' | '>' => *depth += 1, '(' | '<' => *depth -= 1, _ => {} }
            Some((i, *depth))
        }).find(|(_, depth)| *depth < 0)?.0;
        Some(t[open + 1..].to_owned())
    };
    let (to, from) = (class(node.plain_type()).ok_or("pointer to a method")?, class(of.plain_type()).ok_or("pointer to a method")?);
    let ty = |n: N<'a>| types::map_cpp_type(n.plain_type(), ctx);
    // The part stands further back: a function of its own that takes the whole and gives the part.
    if let Some((path, false)) = known::base_path(&to, &from, ctx) {
        let (had, wanted) = (ty(of), ty(node));
        let n = wanted.split_once("fn(").and_then(|(_, p)| {
            let mut depth = 0;
            let end = p.char_indices().find(|(_, c)| { match c { '(' | '[' | '<' => depth += 1, ')' | ']' => depth -= 1, '>' if depth > 0 => depth -= 1, _ => {} } depth < 0 })?.0;
            Some(types::split_top(&p[..end], ",").len())
        }).ok_or("pointer to a method")?;
        let more: String = (1..n).map(|i| format!(", __{i}")).collect();
        let lent = if had.contains("fn(&mut ") { "&mut " } else { "&" };
        return Ok(format!("{{ const __F: {had} = unsafe {{ {expr} }}; let __f: {wanted} = Some(|__o{more}| (__F.unwrap())({lent}__o.{}{more})); __f }}", path.join(".")));
    }
    if !known::base_path(&to, &from, ctx).or_else(|| known::base_path(&from, &to, ctx)).is_some_and(|p| p.1) {
        return Err("pointer to a method of a part that is not at the start".into());
    }
    Ok(format!("unsafe {{ std::mem::transmute::<{}, {}>({expr}) }}", ty(of), ty(node)))
}

/// Between a class and one that it is made of.
fn between<'a>(node: N<'a>, inner: N<'a>, expr: &str, ctx: &Ctx<'a>) -> Result<String, String> {
    let to = types::map_cpp_type(node.plain_type(), ctx);
    let said = known::said(inner);
    let said = said.as_ref();
    let pointer = pointee(&to);
    let raw = |fixed: bool| if fixed { "const" } else { "mut" };
    let start = expr.to_owned();
    let of = types::strip_cv(said.trim_end_matches(['*', '&', ' ']));
    if of.starts_with("std::") || super::class::foreign(&types::map_cpp_type(&of, ctx)) {
        return Ok(inside_library(start, inner, &to, ctx)); // one type in Rust, without parts
    }
    if node.cast == "BaseToDerived" {
        let (path, first) = known::base_path(node.plain_type(), said, ctx).ok_or("cast to a class that is not known")?;
        let class = pointer.map_or(to.as_str(), |p| p.0);
        let fixed = types::is_const_qualified(node.plain_type());
        let at = if pointer.is_some() { start } else { address(&start, if fixed { "const T&" } else { "T&" }) };
        let moved = if first { format!("({at} as *{} {class})", raw(fixed)) } else {
            format!("({at}.wrapping_byte_sub(std::mem::offset_of!({class}, {})) as *{} {class})", path.join("."), raw(fixed))
        };
        return Ok(if pointer.is_some() { moved } else { format!("(*{moved})") });
    }
    // `Seen *const` is a pointer that stays, to something that does not have to.
    let meant = node.plain_type().trim_end();
    let meant = meant.strip_suffix("*const").map_or(meant.to_owned(), |t| format!("{t}*"));
    if let Some(path) = known::library_path(said, &meant, ctx) {
        let (path, of) = (path.join("."), pointer.map_or(to.as_str(), |p| p.0));
        return Ok(match pointer {
            None => format!("(*((&raw const {start}.{path}) as *mut {of}))"),
            Some((_, change)) => format!("{{ let __p = {start}; if __p.is_null() {{ {} }} else {{ (&raw const (*__p).{path}) as *{} {of} }} }}", types::default_value_for(&to), raw(!change)),
        });
    }
    let Some((path, first)) = known::base_path(said, &meant, ctx) else {
        return Ok(inside_library(start, inner, &to, ctx)); // made of something in a library
    };
    if path.is_empty() {
        return Ok(inside_library(start, inner, &to, ctx)); // `formatter<Mode>` is made from `formatter<int>`
    }
    Ok(match pointer {
        None => format!("{start}.{}", path.join(".")),
        Some(_) if first => format!("({start} as {to})"),
        // An empty pointer stays empty.
        Some((_, change)) => format!("{{ let __p = {start}; if __p.is_null() {{ {} }} else {{ &raw {} (*__p).{} }} }}", types::default_value_for(&to), raw(!change), path.join(".")),
    })
}

/// True for a call that gives back a reference: a pointer in Rust, so its value is behind it.
fn gives_place(node: N<'_>) -> bool {
    node.kind.ends_with("CallExpr") && matches!(node.category, "lvalue" | "xvalue")
}

/// `mut ` for a parameter that the body does more with than reading it.
pub fn param_mut(param: N<'_>, body: Option<N<'_>>) -> &'static str {
    fn changes(n: N<'_>, id: &str) -> bool {
        n.inner().iter().any(|k| match k.kind {
            "DeclRefExpr" if k.refers().is_some_and(|r| r.id == id) => n.cast != "LValueToRValue",
            // `std::move(x)` leaves nothing in it.
            "CallExpr" if k.inner().first().is_some_and(|f| bare(*f).refers().is_some_and(|r| matches!(r.name(), "move" | "forward"))) => k.inner().iter().skip(1).any(|a| crate::ast::walk(a).any(|x| x.refers().is_some_and(|r| r.id == id))),
            _ => changes(k, id),
        })
    }
    let ty = param.plain_type();
    let open = !param.name().is_empty() && (!ty.trim_end().ends_with('&') || ty.contains("(lambda at ")) && !types::is_fixed(ty);
    if open && body.is_some_and(|b| changes(b, param.id)) { "mut " } else { "" }
}

/// True for what Rust only allows in `unsafe`.
pub fn is_unsafe<'a>(node: N<'a>, ctx: &Ctx<'a>) -> bool {
    // What stands for a library may be behind a pointer where C++ shows none.
    if ctx.known.places.project {
        return true;
    }
    let points = |n: N<'a>| pointee(&types::map_cpp_type(n.plain_type(), ctx)).is_some();
    let shared = |id: &str| ctx.known.places.value(id).is_some();
    crate::ast::walk(node).any(|n| match (n.kind, n.inner()) {
        ("MemberExpr", [base, ..]) => ctx.known.fields.get(n.decl_id).is_some_and(|f| f.in_union || f.held)
            || (n.arrow && bare(base).kind != "CXXThisExpr" && points(base)),
        ("UnaryOperator", [x]) => n.opcode == "*" && bare(x).kind != "CXXThisExpr" && points(x),
        ("ArraySubscriptExpr", [base, at]) => [base, at].into_iter().any(|b| b.cast != "ArrayToPointerDecay" && points(b)),
        ("BinaryOperator", [_, _]) if n.opcode == "->*" => true,
        ("ConditionalOperator", _) => n.category == "lvalue",
        ("CXXConstructExpr", [_, _]) => types::is_span(&types::map_cpp_type(n.plain_type(), ctx)),
        // Through the pointers to what it uses of the function around it.
        ("LambdaExpr", [closure, ..]) => closure.inner().iter().any(|f| f.kind == "FieldDecl" && f.plain_type().ends_with(['&', '*'])),
        ("BinaryOperator", [a, b]) => n.opcode == "-" && points(a) && points(b),
        ("CallExpr" | "CXXMemberCallExpr" | "CXXOperatorCallExpr", [..]) => gives_place(n),
        ("DeclRefExpr", _) if n.refers().is_some_and(|r| r.kind == "BindingDecl") => true,
        ("DeclRefExpr", _) if n.refers().is_some_and(|r| r.kind == "VarDecl" && (ctx.known.places.lasting.contains(r.id) || !ctx.known.places.own.contains(r.id))) => true,
        ("DeclRefExpr", _) => n.refers().is_some_and(|r| matches!(r.kind, "VarDecl" | "ParmVarDecl") && (shared(r.id) || types::held(r.plain_type()).is_some())),
        ("CStyleCastExpr" | "CXXStaticCastExpr" | "CXXReinterpretCastExpr", _) => matches!(n.category, "lvalue" | "xvalue") || n.cast == "BaseToDerived",
        ("ImplicitCastExpr", _) => n.cast.ends_with("DerivedToBase") && points(n),
        _ => false,
    })
}

/// `p + n` and `p - n`. Moving a pointer asks nothing of what it points to.
fn moved(pointer: &str, by: &str, back: bool) -> String {
    let by = if back { format!("-(({by}) as isize)") } else { format!("({by}) as isize") };
    format!("({pointer}).wrapping_offset({by})")
}

/// `x` as something that a method can be called on. A bare number has no type yet.
fn typed<'a>(x: &str, node: N<'a>, ctx: &Ctx<'a>) -> String {
    if x.contains(|c: char| c.is_ascii_alphabetic()) {
        format!("({x})")
    } else {
        format!("(({x}) as {})", types::map_cpp_type(node.plain_type(), ctx))
    }
}

/// True when writing the place twice would do something twice.
fn acts(place: N<'_>) -> bool {
    crate::ast::walk(place).any(|n| n.kind.ends_with("CallExpr") || n.kind == "CompoundAssignOperator"
        || (n.kind == "UnaryOperator" && matches!(n.opcode, "++" | "--")) || (n.kind == "BinaryOperator" && n.opcode == "="))
}

/// `+`, `-`, `*` and their assignments for the types that wrap. None for everything else.
fn wrapping<'a>(node: N<'a>, lhs: &str, rhs: &str, ctx: &Ctx<'a>) -> Option<String> {
    let method = match node.opcode.trim_end_matches('=') {
        "+" => "wrapping_add",
        "-" => "wrapping_sub",
        "*" => "wrapping_mul",
        _ => return None,
    };
    let (left, right) = (node.inner()[0], node.inner()[1]);
    let ty = types::map_cpp_type(left.plain_type(), ctx);
    let other = types::map_cpp_type(right.plain_type(), ctx);
    match (pointee(&ty), pointee(&other), node.opcode) {
        (Some(_), Some(_), "-") => {
            let to = types::map_cpp_type(node.plain_type(), ctx);
            return Some(format!("(({lhs}).offset_from({rhs}) as {to})"));
        }
        (Some(_), None, "+" | "-") => return Some(moved(lhs, rhs, node.opcode == "-")),
        (None, Some(_), "+") => return Some(moved(rhs, lhs, false)),
        (Some(_), None, "+=" | "-=") => {
            let back = node.opcode == "-=";
            return Some(if acts(left) {
                format!("{{ let __by = {rhs}; let __at = &mut ({lhs}); *__at = {}; }}", moved("*__at", "__by", back))
            } else if acts(right) {
                format!("{{ let __by = {rhs}; {lhs} = {}; }}", moved(lhs, "__by", back))
            } else {
                format!("{lhs} = {}", moved(lhs, rhs, back))
            });
        }
        _ => {}
    }
    if !WRAPS.contains(&ty.as_str()) {
        return None;
    }
    if node.kind == "BinaryOperator" {
        return Some(format!("{}.{method}({rhs})", typed(lhs, left, ctx)));
    }
    // Calculated in a wider type and then cut off gives the same as cutting off first.
    // That is not so for a floating-point value.
    let from = types::map_cpp_type(right.plain_type(), ctx);
    if !WRAPS.contains(&from.as_str()) && !matches!(from.as_str(), "i32" | "i64" | "isize") {
        return None;
    }
    let rhs = if from == ty { rhs.to_owned() } else { format!("({rhs}) as {ty}") };
    Some(if acts(left) {
        format!("{{ let __by = {rhs}; let __at = &mut ({lhs}); *__at = __at.{method}(__by); }}")
    } else if acts(right) {
        format!("{{ let __by = {rhs}; {lhs} = {lhs}.{method}(__by); }}") // the right side comes first
    } else {
        format!("{lhs} = {lhs}.{method}({rhs})")
    })
}

/// `++` and `--`. After the operand they give the value from before.
fn step<'a>(node: N<'a>, place: N<'a>, x: &str, value: bool, ctx: &Ctx<'a>) -> String {
    let ty = types::map_cpp_type(node.plain_type(), ctx);
    let (op, method) = if node.opcode == "++" { ("+", "wrapping_add") } else { ("-", "wrapping_sub") };
    let pointer = pointee(&ty).is_some();
    let number = pointer || WRAPS.contains(&ty.as_str()) || matches!(ty.as_str(), "i32" | "i64" | "isize");
    if !number {
        let one = if matches!(ty.as_str(), "f32" | "f64") { "1.0" } else { "1" };
        return if value && node.postfix && one == "1.0" { format!("{{ let __old = {x}; {x} {op}= {one}; __old }}") } else { format!("{{ {x} {op}= {one}; {x} }}") };
    }
    let (first, x) = if acts(place) { (format!("let __at = &mut ({x}); "), "(*__at)") } else { (String::new(), x) };
    let change = if pointer { format!("{x} = {}", moved(x, "1", op == "-")) } else if WRAPS.contains(&ty.as_str()) { format!("{x} = {x}.{method}(1)") } else { format!("{x} {op}= 1") };
    if !value {
        if first.is_empty() { change } else { format!("{{ {first}{change}; }}") }
    } else if node.postfix {
        format!("{{ {first}let __old = {x}; {change}; __old }}")
    } else {
        format!("{{ {first}{change}; {x} }}")
    }
}

/// A string as Clang writes it. The wide ones become numbers with the zero at the end that C++ adds.
pub fn literal(raw: &str) -> Result<String, String> {
    let open = raw.find('"').ok_or("malformed string")?;
    let (kind, text) = (&raw[..open], raw[open + 1..].strip_suffix('"').ok_or("malformed string")?);
    let mut units: Vec<u32> = Vec::new();
    let narrow = matches!(kind, "" | "u8");
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        let mut put = |c: char| match kind {
            "" | "u8" => units.extend(c.encode_utf8(&mut [0; 4]).bytes().map(u32::from)),
            "U" => units.push(c as u32),
            _ => units.extend(c.encode_utf16(&mut [0; 2]).iter().map(|u| u32::from(*u))),
        };
        if c != '\\' {
            put(c);
            continue;
        }
        let code = |it: &mut std::iter::Peekable<std::str::Chars<'_>>, radix: u32, most: usize, first: u32| {
            let mut v = first;
            for _ in 0..most {
                let Some(d) = it.peek().and_then(|d| d.to_digit(radix)) else { break };
                v = v.wrapping_mul(radix) + d;
                it.next();
            }
            v
        };
        match it.next().ok_or("malformed string")? {
            'n' => put('\n'),
            't' => put('\t'),
            'r' => put('\r'),
            'a' => put('\x07'),
            'b' => put('\x08'),
            'v' => put('\x0b'),
            'f' => put('\x0c'),
            'x' => { let v = code(&mut it, 16, 8, 0); units.push(v); }
            'u' => put(char::from_u32(code(&mut it, 16, 4, 0)).ok_or("malformed string")?),
            'U' => put(char::from_u32(code(&mut it, 16, 8, 0)).ok_or("malformed string")?),
            d if d.is_digit(8) => { let v = code(&mut it, 8, 2, d.to_digit(8).unwrap_or(0)); units.push(v); }
            other => put(other),
        }
    }
    if !narrow {
        units.push(0);
        let ty = if kind == "U" { "u32" } else { "u16" };
        return Ok(format!("[{}]", units.iter().map(|u| format!("{u}{ty}")).collect::<Vec<_>>().join(", ")));
    }
    let bytes: Vec<u8> = units.iter().map(|u| *u as u8).collect();
    Ok(match std::str::from_utf8(&bytes) {
        Ok(text) => format!("{text:?}"),
        Err(_) => format!("b\"{}\"", bytes.escape_ascii()),
    })
}

/// `std::endl` and its like, which are templates of the library.
fn of_streams(r: N<'_>, ctx: &Ctx<'_>) -> bool {
    ctx.known.places.project && matches!(r.name(), "endl" | "ends" | "flush" | "ws") && r.plain_type().contains("stream")
}

pub(super) fn arguments<'a>(callee: N<'a>, args: &[N<'a>], ctx:&mut Ctx<'a>) -> Result<Vec<String>,String> {
    let mut target=callee;
    while matches!(target.kind,"ImplicitCastExpr"|"ParenExpr") {
        target=target.inner().first().ok_or("missing call target")?;
    }
    let id=target.refers().map_or(target.decl_id,|d|d.id);
    // `R (*)(A, B)` takes the same as the function behind it.
    let called = target.refers().map_or(target.plain_type(), |d| d.plain_type());
    // `using F = void(int&); F* f;`
    let alias = called.trim_start_matches("const ").trim_end_matches("const").trim_end_matches(['*', ' ']).rsplit("::").next().unwrap_or_default();
    let called = ctx.known.places.calls.get(alias).copied().filter(|is| !is.is_empty() && !called.contains('(')).unwrap_or(called).trim_end_matches("const").replacen("(*)", " ", 1).replacen("(*const)", " ", 1).replace("  ", " ");
    let given = match target.refers() {
        _ if called.contains(" (") && !target.refers().is_some_and(|d| matches!(d.kind, "FunctionDecl" | "CXXMethodDecl")) && types::function_type(&called) => {
            crate::compare_cpp::split_fn_signature(&called).map_or_else(Vec::new, |s| s.1)
        }
        Some(d) => crate::compare_cpp::split_fn_signature(d.plain_type()).map_or_else(Vec::new, |s| s.1),
        None => super::class::parameters(id, ctx),
    };
    args.iter().enumerate().map(|(i,a)| {
        let value = if a.kind!="CXXDefaultArgExpr" || !a.inner().is_empty() {draft_expr(a,ctx)?} else {known::default_argument(id,i,ctx)?};
        Ok(given.get(i).map_or_else(|| value.clone(), |ty| super::class::lent(&value, a, ty, ctx)))
    }).collect()
}

/// The first value of something. A text there fills a table of letters, with zeros after it.
pub fn draft_value<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let value = draft_expr(node, ctx)?;
    if bare(node).kind != "StringLiteral" || crate::ast::walk(node).any(|k| k.cast == "ArrayToPointerDecay" || k.kind == "CXXConstructExpr") || value.starts_with('[') {
        return Ok(value);
    }
    let ty = types::map_cpp_type(bare(node).plain_type(), ctx);
    let Some((letter, places)) = ty.strip_prefix('[').and_then(|t| t.strip_suffix(']')).and_then(|t| t.rsplit_once(';')) else { return Ok(value) };
    let places: usize = places.trim().parse().map_err(|_| "text of unknown length")?;
    let text = value.trim_matches(['(', ')']);
    let text = text.strip_prefix("b\"").map_or_else(|| ascii(text).strip_prefix('"').unwrap_or_default().to_owned(), str::to_owned);
    let mut all = letters(text.strip_suffix('"').ok_or("text of an unknown kind")?);
    all.resize(places, 0);
    let one = |b: &u8| if letter == "i8" { (*b as i8).to_string() } else { b.to_string() };
    let mut said: Vec<String> = all.iter().map(one).collect();
    if let Some(first) = said.first_mut() {
        first.push_str(letter);
    }
    Ok(format!("[{}]", said.join(", ")))
}

/// The bytes that stand between the quotes of `b""`.
fn letters(text: &str) -> Vec<u8> {
    let (mut out, mut it) = (Vec::new(), text.bytes());
    while let Some(b) = it.next() {
        out.push(if b != b'\\' { b } else {
            match it.next() {
                Some(b'n') => b'\n', Some(b'r') => b'\r', Some(b't') => b'\t', Some(b'0') => 0,
                Some(b'x') => {
                    let code: String = it.by_ref().take(2).map(char::from).collect();
                    u8::from_str_radix(&code, 16).unwrap_or(b'?')
                }
                Some(other) => other,
                None => b'\\',
            }
        });
    }
    out
}

/// The text itself, unless its letters are wider or no text for Rust.
pub fn literal_text(node: N<'_>) -> Option<String> {
    literal(node.value?).ok().filter(|t| t.starts_with('"'))
}

/// `"text"` where C++ wants a pointer to it. The zero at its end counts too.
pub fn c_string(text: &str, to: &str) -> String {
    let mut text = text;
    while let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        text = inner; // `("text")`, as macros write it
    }
    if text.starts_with('[') {
        return format!("(&{text} as *const _ as {to})"); // the wide ones are tables of numbers
    }
    let bytes = if let Some(b) = text.strip_prefix("b\"") { format!("b\"{}", b) } else { format!("b{}", ascii(text)) };
    format!("({}\\0\".as_ptr() as {to})", &bytes[..bytes.len() - 1])
}

/// A Rust string as it can stand in `b""`.
fn ascii(text: &str) -> String {
    let mut out = String::new();
    let mut it = text.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' if it.as_str().starts_with("u{") => {
                let code: String = it.by_ref().skip(2).take_while(|c| *c != '}').collect();
                let c = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32).unwrap_or('?');
                out.extend(c.encode_utf8(&mut [0; 4]).bytes().map(|b| format!("\\x{b:02x}")));
            }
            '\\' => { out.push(c); out.extend(it.next()); }
            c if c.is_ascii() => out.push(c),
            c => out.extend(c.encode_utf8(&mut [0; 4]).bytes().map(|b| format!("\\x{b:02x}"))),
        }
    }
    out
}

/// An expression of which only the effect counts, not the value.
pub fn draft_effect<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    match (node.kind, node.inner()) {
        ("ParenExpr" | "ExprWithCleanups", [inner]) => draft_effect(inner, ctx),
        ("BinaryOperator" | "CompoundAssignOperator", [_, _]) if node.opcode.ends_with('=') && !matches!(node.opcode, "==" | "!=" | "<=" | ">=") => assign(node, ctx),
        ("BinaryOperator", [first, second]) if node.opcode == "," => Ok(format!("{{ {}; {}; }}", draft_effect(first, ctx)?, draft_effect(second, ctx)?)),
        ("UnaryOperator", [place]) if matches!(node.opcode, "++" | "--") => {
            let x = draft_expr(place, ctx)?;
            Ok(step(node, place, &x, false, ctx))
        }
        // The place that a call gives back is not looked at.
        _ if gives_place(node) => if node.kind == "CXXOperatorCallExpr" { super::class::draft_operator_call(node, ctx) } else { draft_expr(node, ctx) }.map(|x| match behind(&x) {
            Some(call) if call.ends_with(')') => call.to_owned(),
            _ => x,
        }),
        ("CXXOperatorCallExpr", _) => super::class::draft_operator_call(node, ctx),
        _ => draft_expr(node, ctx),
    }
}

/// `byte |= number`: C++ calculates in the wider type and cuts off what does not fit.
fn widened<'a>(node: N<'a>, lhs: &str, rhs: &str, ctx: &Ctx<'a>) -> Option<String> {
    let op = node.opcode.strip_suffix('=').filter(|op| !op.is_empty())?;
    let (left, right) = (node.inner()[0], node.inner()[1]);
    let (ty, from) = (types::map_cpp_type(left.plain_type(), ctx), types::map_cpp_type(right.plain_type(), ctx));
    let number = |t: &str| known::is_plain(t) && t != "bool" && !t.starts_with(['*', '[']);
    let shift = matches!(op, "<<" | ">>");
    let small = matches!(ty.as_str(), "i8" | "u8" | "i16" | "u16");
    let wide = if shift { "i32" } else { from.as_str() };
    if ty == "bool" && from == "i32" {
        return Some(format!("{lhs} = ((({lhs}) as i32) {op} {rhs}) != 0")); // `flag |= other`
    }
    if !number(&ty) || !number(&from) || (if shift { !small } else { ty == from }) {
        return None;
    }
    Some(if acts(left) {
        format!("{{ let __by = {rhs}; let __at = &mut ({lhs}); *__at = (((*__at) as {wide}) {op} __by) as {ty}; }}")
    } else if acts(right) {
        format!("{{ let __by = {rhs}; {lhs} = ((({lhs}) as {wide}) {op} __by) as {ty}; }}")
    } else {
        format!("{lhs} = ((({lhs}) as {wide}) {op} {rhs}) as {ty}")
    })
}

/// `p` of `(*p)`, when both brackets belong together.
pub fn behind(x: &str) -> Option<&str> {
    let inner = x.strip_prefix("(*")?.strip_suffix(')')?;
    let mut depth = 0i32;
    // A bracket in a text could count wrong; then nothing is taken off.
    let whole = !inner.contains(['"', '\'']) && inner.chars().all(|c| { match c { '(' => depth += 1, ')' => depth -= 1, _ => {} } depth >= 0 });
    (whole && depth == 0).then_some(inner)
}

/// `a = b`, `a += b`... In Rust it has no value.
fn assign<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let lhs = draft_expr(node.inner()[0], ctx)?;
    let rhs = draft_expr(node.inner()[1], ctx)?;
    Ok(wrapping(node, &lhs, &rhs, ctx).or_else(|| widened(node, &lhs, &rhs, ctx)).unwrap_or_else(|| format!("{lhs} {} {rhs}", node.opcode)))
}

/// `a < b`, `a && b` and `!a`, which are numbers in C.
fn asks(node: N<'_>) -> bool {
    match node.kind {
        "BinaryOperator" => matches!(node.opcode, "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||"),
        "UnaryOperator" => node.opcode == "!",
        _ => false,
    }
}

/// Something that says yes or no. In C that is every number that is not 0 and every place that is not empty.
pub fn truth<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    if let ("ParenExpr", [inner]) = (node.kind, node.inner()) {
        return Ok(format!("({})", truth(inner, ctx)?));
    }
    let ty = types::map_cpp_type(&types::strip_cv(node.plain_type()), ctx);
    if asks(node) && ty == "i32" {
        ctx.truth = true;
        return draft_expr(node, ctx);
    }
    if let ("ImplicitCastExpr", "IntegralCast", [inner]) = (node.kind, node.cast, node.inner()) && ty != "bool" {
        return truth(inner, ctx);
    }
    if node.kind == "IntegerLiteral" && ty == "i32" {
        return Ok((node.value != Some("0")).to_string());
    }
    let x = draft_expr(node, ctx)?;
    Ok(match ty.as_str() {
        "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "usize" | "isize" => format!("(({x}) != 0)"),
        "f32" | "f64" => format!("(({x}) != 0.0)"),
        t if types::is_call(t) && !node.plain_type().contains("std::") => format!("({x}).is_some()"),
        t if pointee(t).is_some() && bare(node).kind != "CXXThisExpr" => format!("(!({x}).is_null())"),
        // An enum in C. In C++ something of a class has become a `bool` before.
        t if t.starts_with("crate::") && !t.contains('<') && ctx.known.records(&types::strip_cv(node.plain_type())).is_empty() => format!("(({x}) != 0)"),
        _ => x,
    })
}

/// True for a value that is a class of the project.
fn whole_struct<'a>(node: N<'a>, ty: &str, ctx: &Ctx<'a>) -> bool {
    !known::is_plain(ty) && !types::is_call(ty) && !ty.starts_with(['[', '(']) && (ctx.known.places.project && ty.starts_with(super::library::MODULE)) || !known::is_plain(ty) && !types::is_call(ty) && !ty.starts_with(['[', '(']) && !ctx.known.records(&types::strip_cv(node.plain_type())).is_empty()
}

/// `NULL` as C writes it, whatever it stands for.
fn is_null(node: N<'_>) -> bool {
    match (node.kind, node.inner()) {
        ("ImplicitCastExpr" | "CStyleCastExpr" | "ParenExpr", [inner]) => node.cast == "NullToPointer" || is_null(inner),
        _ => false,
    }
}

pub fn draft_expr<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let truth = std::mem::take(&mut ctx.truth);
    if !truth && asks(node) && node.plain_type() == "int" {
        ctx.truth = true;
        return Ok(format!("(({}) as i32)", draft_expr(node, ctx)?));
    }
    match node.kind {
        "IntegerLiteral" => Ok(node.value.unwrap_or("0").to_owned()),
        "FloatingLiteral" => {
            let v = node.value.unwrap_or("0.0");
            Ok(if v.contains(['.', 'e', 'E']) { v.to_owned() } else { format!("{v}.0") })
        }
        "CharacterLiteral" => {
            let (v, ty) = (node.number().unwrap_or(0), types::map_cpp_type(node.plain_type(), ctx));
            // `'\xff'` is -1 where `char` has a sign.
            let v = if ty == "i8" { i128::from(v as i8) } else { v };
            Ok(if v < 0 { format!("({v}{ty})") } else { format!("{v}{ty}") })
        }
        "StringLiteral" => literal(node.value.unwrap_or("\"\"")),
        "CXXBoolLiteralExpr" => Ok(node.value.unwrap_or("false").to_owned()),
        "CXXNullPtrLiteralExpr" => Ok("std::ptr::null_mut()".to_owned()),
        "CXXThisExpr" => Ok(match ctx.me {
            "self" => format!("(&raw {} *self)", if node.plain_type().starts_with("const ") { "const" } else { "mut" }),
            "this" => "(&raw mut this)".to_owned(),
            "(*this)" => "(&raw mut *this)".to_owned(),
            _ => "__this".to_owned(),
        }),
        "CXXStdInitializerListExpr" => Ok(format!("Vec::from({})", listed(&node, ctx)?)),
        "ParenExpr" => {
            let inner = node.inner().first().ok_or("empty ParenExpr")?;
            Ok(format!("({})", draft_expr(inner, ctx)?))
        }
        // `(struct Buffer){a, 0}`
        "CompoundLiteralExpr" => draft_expr(node.inner().first().ok_or("empty CompoundLiteralExpr")?, ctx),
        "ImplicitCastExpr"
        | "CXXRewrittenBinaryOperator"
        | "MaterializeTemporaryExpr"
        | "ExprWithCleanups"
        | "CXXBindTemporaryExpr"
        | "PredefinedExpr"
        | "CXXDefaultArgExpr"
        | "ConstantExpr" => {
            if let Some(v) = node.value
                && node.kind == "ConstantExpr"
                && (v.parse::<i128>().is_ok() || matches!(v, "true" | "false"))
            {
                return Ok(v.to_owned());
            }
            let inner = node.inner().first().ok_or_else(|| format!("empty {}", node.kind))?;
            if node.kind == "ImplicitCastExpr" && node.cast == "NullToPointer" {
                return Ok(types::default_value_for(&types::map_cpp_type(node.plain_type(), ctx)));
            }
            let expr = draft_expr(inner, ctx)?;
            if node.kind == "ImplicitCastExpr" {
                let to = types::map_cpp_type(node.plain_type(), ctx);
                match (node.cast, pointee(&to)) {
                    ("BaseToDerivedMemberPointer" | "DerivedToBaseMemberPointer", _) => return method_pointer(node, *inner, &expr, ctx),
                    ("DerivedToBase" | "UncheckedDerivedToBase", _) => return between(node, inner, &expr, ctx),
                    // `(*f)(x)`
                    ("FunctionToPointerDecay", _) if bare(inner).kind == "UnaryOperator" => return Ok(expr),
                    // C copies a whole struct where C++ would call a constructor.
                    ("LValueToRValue", _) if whole_struct(node, &to, ctx) => return Ok(format!("({expr}).clone()")),
                    ("FunctionToPointerDecay", _) if types::is_call(&to) => return Ok(match draft_callee(inner, ctx)?.as_str() {
                        // Rust's own never comes back, which makes it another type.
                        "std::process::abort" => "Some(|| std::process::abort())".into(),
                        name => format!("Some({name})"),
                    }),
                    ("PointerToBoolean" | "MemberPointerToBoolean", _) if types::is_call(&types::map_cpp_type(inner.plain_type(), ctx)) => return Ok(format!("({expr}).is_some()")),
                    ("NullToMemberPointer", _) => return Ok("None".into()),
                    ("IntegralToBoolean", _) => return Ok(format!("(({expr}) != 0)")),
                    ("FloatingToBoolean", _) => return Ok(format!("(({expr}) != 0.0)")),
                    ("PointerToBoolean", _) if pointee(&types::map_cpp_type(inner.plain_type(), ctx)).is_some() => {
                        return Ok(if bare(inner).kind == "CXXThisExpr" { "true".into() } else { format!("(!({expr}).is_null())") });
                    }
                    ("BitCast", Some(_)) => return Ok(format!("(({expr}) as {to})")),
                    ("FloatingToIntegral" | "FloatingCast", _) if types::map_cpp_type(inner.plain_type(), ctx) == ctx.own("CppHalf") => return Ok(if to == ctx.own("CppHalf") { expr } else { format!("(({expr}).real() as {to})") }),
                    ("IntegralToFloating" | "FloatingCast", _) if to == ctx.own("CppHalf") => return Ok(format!("{to}::of(({expr}) as f64)")),
                    ("FloatingToIntegral" | "IntegralToFloating" | "FloatingCast", _) if known::is_plain(&to) => return Ok(format!("(({expr}) as {to})")),
                    ("ArrayToPointerDecay", Some((_, change))) => {
                        if bare(inner).kind == "StringLiteral" {
                            return Ok(c_string(&expr, &to));
                        }
                        if let [when, yes, no] = bare(inner).inner() && bare(inner).kind == "ConditionalOperator" && [yes, no].iter().all(|t| bare(t).kind == "StringLiteral") {
                            let (when, yes, no) = (draft_expr(when, ctx)?, draft_expr(yes, ctx)?, draft_expr(no, ctx)?);
                            return Ok(format!("(if {when} {{ {} }} else {{ {} }})", c_string(&yes, &to), c_string(&no, &to)));
                        }
                        return Ok(format!("({expr}).{}()", if change { "as_mut_ptr" } else { "as_ptr" }));
                    }
                    _ => {}
                }
            }
            if node.kind == "ImplicitCastExpr" && node.cast == "IntegralCast" {
                let target = types::map_cpp_type(node.plain_type(), ctx);
                if matches!(target.as_str(), "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "usize" | "isize") {
                    return Ok(format!("(({expr}) as {target})"));
                }
            }
            Ok(expr)
        }
        "CXXStaticCastExpr" | "CXXReinterpretCastExpr" | "CXXConstCastExpr" | "CStyleCastExpr" | "CXXFunctionalCastExpr" => {
            let inner = node.inner().first().ok_or_else(|| format!("empty {}", node.kind))?;
            let expr = draft_expr(inner, ctx)?;
            let target = types::map_cpp_type(node.plain_type(), ctx);
            if node.kind == "CXXConstCastExpr" && !types::is_const_qualified(node.plain_type()) {
                let from = types::map_cpp_type(inner.plain_type(), ctx);
                if target.starts_with("*mut ") && from.starts_with("*const ") {
                    return Ok(format!("(({expr}) as {target})"));
                }
                if node.category == "lvalue" && types::is_const_qualified(inner.plain_type()) {
                    return Ok(format!("(*(&raw const {expr}).cast_mut())"));
                }
            }
            if node.kind == "CXXConstCastExpr" || (node.kind == "CXXFunctionalCastExpr"
                && matches!(inner.kind, "InitListExpr" | "CXXConstructExpr")) {
                return Ok(expr);
            }
            if matches!(node.cast, "BaseToDerivedMemberPointer" | "DerivedToBaseMemberPointer") {
                return method_pointer(node, *inner, &expr, ctx);
            }
            if matches!(node.cast, "DerivedToBase" | "UncheckedDerivedToBase" | "BaseToDerived") {
                return between(node, inner, &expr, ctx);
            }
            if types::held(node.plain_type()).is_some() || matches!(node.category, "lvalue" | "xvalue") {
                // `static_cast<T&>(x)`: the same place, seen as something else if need be.
                let to = types::map_cpp_type(node.plain_type().trim_end_matches(['&', ' ']), ctx);
                if types::map_cpp_type(inner.plain_type(), ctx) == to {
                    return Ok(expr);
                }
                let fixed = types::is_fixed(node.plain_type().trim_end_matches(['&', ' ']));
                let at = address(&expr, if fixed { "const T&" } else { "T&" });
                return Ok(format!("(*({at} as *{} {to}))", if fixed { "const" } else { "mut" }));
            }
            if target.starts_with('[') {
                return Ok(expr); // `std::array<u8, 8>()`
            }
            if types::is_call(&target) {
                let from = types::map_cpp_type(inner.plain_type(), ctx);
                return Ok(if from == target { expr } else { format!("unsafe {{ std::mem::transmute::<{from}, {target}>({expr}) }}") });
            }
            if target == "()" {
                // `(void)x`: a place stays as it is.
                return Ok(if matches!(inner.category, "lvalue" | "xvalue") { format!("{{ let _ = &raw const {expr}; }}") } else { format!("{{ {expr}; }}") });
            }
            if expr == "Default::default()" {
                return Ok(format!("<{target}>::default()"));
            }
            // The address of a function as a number, or as a pointer to anything.
            if expr != "None" && types::map_cpp_type(inner.plain_type(), ctx).starts_with("Option<fn(") {
                return Ok(format!("(({expr}).map_or(0, |f| f as usize) as {target})"));
            }
            Ok(format!("(({expr}) as {target})"))
        }
        "CXXPseudoDestructorExpr" => Err("destructor of a plain value".into()),
        // The whole list, once for every place of it.
        "ArrayInitLoopExpr" => {
            let of = node.inner().first().and_then(|o| o.inner().first()).ok_or("empty ArrayInitLoopExpr")?;
            Ok(format!("({}).clone()", draft_expr(of, ctx)?))
        }
        "DeclRefExpr" => {
            if let Some(r) = node.refers() && !ctx.refs.contains_key(r.id) && let Some(place) = ctx.parts.get(r.id) {
                return Ok(place.clone());
            }
            let raw = node
                .refers()
                .map(|r| r.name())
                .filter(|s| !s.is_empty())
                .or(node.name)
                .unwrap_or("");
            if raw.is_empty() {
                return Err("unnamed DeclRefExpr".into());
            }
            if let Some(r) = node.refers()
                && let Some(tname) = ctx.template_names.get(r.id)
                // `std::endl` and its like
                && !of_streams(r, ctx)
            {
                return Ok(tname.clone());
            }
            if let Some(r) = node.refers() {
                super::library::system(r, ctx);
            }
            if let Some(path) = node.refers().and_then(|r| ctx.known.places.value(ctx.known.first(r.id)).or_else(|| ctx.known.places.value(r.id))) {
                // A reference is a pointer that has to be followed too.
                let held = node.refers().is_some_and(|r| r.kind == "VarDecl" && types::held(r.plain_type()).is_some());
                return Ok(if held { format!("(*{path})") } else { path.clone() });
            }
            // A variable of this function, also of one that a header of a library brings along.
            let here = node.refers().is_some_and(|r| ctx.locals.contains_key(r.id) || ctx.refs.contains_key(r.id));
            if !here && let Some(path) = super::library::value(node, ctx).or_else(|| super::library::function(node, &[], None, ctx)) {
                return Ok(path);
            }
            if let Some(pointer) = node.refers().and_then(|r| ctx.refs.get(r.id)) {
                let place = format!("(*{pointer})");
                let twice = pointer.ends_with(".at()") && node.refers().is_some_and(|r| types::held(r.plain_type()).is_some());
                return Ok(if twice { format!("(*{place})") } else { place });
            }
            if let Some(value) = node.refers().and_then(|r| ctx.constants_here.get(r.id)) {
                return Ok(value.clone());
            }
            let id = node.refers().and_then(|r| ctx.locals.get(r.id)).cloned().unwrap_or_else(|| ident(raw));
            if node.refers().is_some_and(|r| matches!(r.kind, "VarDecl" | "ParmVarDecl" | "BindingDecl") && types::held(r.plain_type()).is_some() && !ctx.by_value.contains(r.id)) {
                Ok(format!("(*{id})"))
            } else {
                Ok(id)
            }
        }
        "MemberExpr" => {
            if let Some(path) = ctx.known.places.value(node.decl_id) {
                return Ok(path.clone()); // shared by all objects of the class
            }
            let base = node.inner().first().ok_or("empty MemberExpr")?;
            if node.name() == "npos" {
                return Ok("u64::MAX".into()); // of a text
            }
            let b = object(*base, node.arrow, ctx)?;
            let field = ctx.known.fields.get(node.decl_id);
            let fid = match (node.name(), field) {
                ("", Some(f)) => f.name.clone(),
                ("", None) => return Err("unnamed MemberExpr".into()),
                (name, _) => ident(name),
            };
            let part = matches!(node.name(), "first" | "second")
                && types::parts(&types::map_cpp_type(&types::behind(&known::said(base)), ctx)).is_some();
            let fid = if part { if node.name() == "first" { "0".into() } else { "1".into() } } else { fid };
            if let Some(f) = field {
                // The class that has the field, not one that is made from it.
                let owner = if base.cast.ends_with("DerivedToBase") { base.plain_type().into() } else { known::said(base) };
                super::library::field(&types::strip_cv(owner.trim_end_matches(['*', '&', ' '])), &fid, f, ctx);
            }
            // A library's number with a type of its own, and what it keeps it in.
            if ctx.known.places.project && !node.arrow && field.is_none_or(|f| !f.in_union) && let of = types::map_cpp_type(&types::behind(base.plain_type()), ctx)
                && known::is_plain(&of) && !of.starts_with(['*', '[']) && known::is_plain(&types::map_cpp_type(node.plain_type(), ctx)) {
                return Ok(b);
            }
            let mut place = format!("{b}.{fid}");
            // `mutable`: a `const` method may change it.
            if ctx.current_method_const && ctx.known.places.project && b == "self" && field.is_some_and(|f| !f.held) && known::is_plain(&types::map_cpp_type(node.plain_type(), ctx))
                && !types::is_fixed(node.plain_type()) && node.category == "lvalue" {
                place = format!("(*(&raw const {place}).cast_mut())");
            }
            Ok(if field.is_some_and(|f| f.wrapped || f.held) { format!("(*{place})") } else { place })
        }
        "ArraySubscriptExpr" => {
            if node.inner().len() < 2 {
                return Err("malformed ArraySubscriptExpr".into());
            }
            let (mut base, mut at) = (node.inner()[0], node.inner()[1]);
            if pointee(&types::map_cpp_type(at.plain_type(), ctx)).is_some() {
                std::mem::swap(&mut base, &mut at); // `2[table]`
            }
            let idx = draft_expr(at, ctx)?;
            if let Some(place) = first_the_index(base, &idx, ctx) {
                return place;
            }
            if base.cast == "ArrayToPointerDecay" && let [table] = base.inner() && bare(table).kind != "StringLiteral" {
                return Ok(format!("{}[({idx}) as usize]", draft_expr(table, ctx)?));
            }
            let arr = draft_expr(base, ctx)?;
            Ok(if pointee(&types::map_cpp_type(base.plain_type(), ctx)).is_some() {
                format!("(*{})", moved(&arr, &idx, false))
            } else {
                format!("{arr}[({idx}) as usize]")
            })
        }
        "BinaryOperator" | "CompoundAssignOperator" => {
            if node.inner().len() < 2 {
                return Err(format!("malformed {}", node.kind));
            }
            let op = node.opcode;
            if op.ends_with('=') && !matches!(op, "==" | "!=" | "<=" | ">=") {
                // `a = b = c`: the place is the value. It is worked out once.
                let place = node.inner()[0];
                let x = draft_expr(place, ctx)?;
                return Ok(if acts(place) {
                    let rhs = draft_expr(node.inner()[1], ctx)?;
                    let set = wrapping(node, "(*__to)", &rhs, ctx).unwrap_or_else(|| format!("(*__to) {op} {rhs}"));
                    format!("{{ let __to = &mut ({x}); {set}; *__to }}")
                } else {
                    format!("{{ {}; {x} }}", assign(node, ctx)?)
                });
            }
            if op.ends_with(".*") || op.ends_with("->*") {
                // `self->*origin` where the version of the template says which field that is: `&Room::door`.
                let mut said = node.inner()[1];
                while matches!(said.kind, "SubstNonTypeTemplateParmExpr" | "ConstantExpr" | "ParenExpr" | "ImplicitCastExpr") && let Some(inner) = said.inner().last() {
                    said = *inner;
                }
                let field = said.inner().first().filter(|_| said.opcode == "&").and_then(|d| d.refers()).and_then(|d| ctx.known.fields.get(d.id)).filter(|f| !f.wrapped && !f.held);
                let name = field.map(|f| f.name.clone()).ok_or("pointer to a field")?;
                return Ok(format!("{}.{name}", object(node.inner()[0], op.starts_with('-'), ctx)?));
            }
            // What `std::atomic<bool>` is here is a number elsewhere, but it cannot be copied.
            let kept = |ty: &str| !super::known::is_plain(ty) || super::keys::atomic(ty);
            if op == "," && matches!(node.category, "lvalue" | "xvalue") && kept(&types::map_cpp_type(node.plain_type(), ctx)) {
                return Ok(format!("(*{{ {}; &raw const {} }}.cast_mut())", draft_effect(node.inner()[0], ctx)?, draft_expr(node.inner()[1], ctx)?));
            }
            if op == "," {
                return Ok(format!("{{ {}; {} }}", draft_effect(node.inner()[0], ctx)?, draft_expr(node.inner()[1], ctx)?));
            }
            if matches!(op, "&&" | "||") && node.plain_type() == "int" {
                return Ok(format!("{} {op} {}", self::truth(node.inner()[0], ctx)?, self::truth(node.inner()[1], ctx)?));
            }
            // A function that may be missing is an `Option`, and nothing compares that with a place.
            if let (true, [a, b]) = (matches!(op, "==" | "!="), node.inner()) && let Some(f) = if is_null(b) { Some(a) } else if is_null(a) { Some(b) } else { None }
                && types::is_call(&types::map_cpp_type(&types::strip_cv(f.plain_type()), ctx)) {
                return Ok(format!("({}).{}()", draft_expr(f, ctx)?, if op == "==" { "is_none" } else { "is_some" }));
            }
            let lhs = draft_expr(node.inner()[0], ctx)?;
            if op == "<=>" {
                let rhs = draft_expr(node.inner()[1], ctx)?;
                return Ok(format!("({lhs}).partial_cmp(&({rhs})).map_or(f32::NAN, |o| o as i8 as f32)"));
            }
            // `1ULL << n` is as wide as its left side.
            let lhs = if matches!(op, "<<" | ">>") && !lhs.contains(|c: char| c.is_ascii_alphabetic()) { format!("({lhs} as {})", types::map_cpp_type(node.plain_type(), ctx)) } else { lhs };
            let rhs = draft_expr(node.inner()[1], ctx)?;
            if let Some(wrapped) = wrapping(node, &lhs, &rhs, ctx) {
                Ok(wrapped)
            } else {
                // `T*` with `const T*`: C++ makes the first one like the second, Rust compares only the same.
                let own = |mut n: N<'a>| {
                    while n.kind == "ImplicitCastExpr" && matches!(n.cast, "NoOp" | "LValueToRValue") && let [k] = n.inner() { n = k }
                    types::map_cpp_type(n.plain_type().trim_end().trim_end_matches("const").trim_end(), ctx)
                };
                let (a, b) = (own(node.inner()[0]), own(node.inner()[1]));
                let (lhs, rhs) = match (a.split_once(' '), b.split_once(' ')) {
                    (Some(("*mut", _)), Some(("*const", _))) => (format!("({lhs}).cast_const()"), rhs),
                    (Some(("*const", _)), Some(("*mut", _))) => (lhs, format!("({rhs}).cast_const()")),
                    _ => (lhs, rhs),
                };
                Ok(format!("{lhs} {op} {rhs}"))
            }
        }
        "UnaryOperator" => {
            let inner = node.inner().first().ok_or("empty UnaryOperator")?;
            if node.opcode == "!" && node.plain_type() == "int" {
                return Ok(format!("!({})", self::truth(inner, ctx)?));
            }
            if node.opcode == "&" && let Some(at) = known::offset_from_nothing(*inner, ctx) {
                return Ok(format!("({at} as usize as {})", types::map_cpp_type(node.plain_type(), ctx)));
            }
            let x = draft_expr(inner, ctx)?;
            match node.opcode {
                "++" | "--" => Ok(step(node, inner, &x, true, ctx)),
                "-" if WRAPS.contains(&types::map_cpp_type(node.plain_type(), ctx).as_str()) => Ok(format!("{}.wrapping_neg()", typed(&x, node, ctx))),
                "-" if bare(inner).kind == "IntegerLiteral" => Ok(format!("(-{x}{})", types::map_cpp_type(inner.plain_type(), ctx))),
                "-" => Ok(format!("-({x})")),
                "+" => Ok(format!("({x})")),
                "!" => Ok(format!("!({x})")),
                "~" => Ok(format!("!({x})")),
                "*" if bare(node.inner()[0]).kind == "CXXThisExpr" => Ok(if ctx.me == "self" { "(*self)".into() } else { ctx.me.to_owned() }),
                // What a function pointer points to is the function, which is the pointer again.
                "*" if types::is_call(&types::map_cpp_type(&types::strip_cv(inner.plain_type()), ctx)) => Ok(x),
                "*" => Ok(format!("(*({x}))")),
                // C gives `(Room){1, 2}` a place of its own, which lasts longer than the expression.
                "&" if bare(inner).kind == "CompoundLiteralExpr" => Ok(format!("(&mut {x} as {})", types::map_cpp_type(node.plain_type(), ctx))),
                "&" => {
                    let ty = types::map_cpp_type(node.plain_type(), ctx);
                    Ok(match pointee(&ty) {
                        // The address of a function is the function.
                        None if types::is_call(&ty) && x.starts_with(super::library::MODULE) && bare(inner).refers().is_some_and(|m| m.kind == "CXXMethodDecl") => super::library::pointed(&x, &ty, ctx).unwrap_or(format!("Some({x})")),
                        None if types::is_call(&ty) => format!("Some({})", bare(inner).refers().and_then(|m| super::dispatch::pointed(m, ctx)).unwrap_or(x)),
                        Some((_, false)) => format!("(&raw const {x})"),
                        _ => format!("(&raw mut {x})"),
                    })
                }
                other => Err(format!("unsupported unary op {other}")),
            }
        }
        "ConditionalOperator" => {
            if node.inner().len() < 3 {
                return Err("malformed ConditionalOperator".into());
            }
            let c = self::truth(node.inner()[0], ctx)?;
            let t = draft_expr(node.inner()[1], ctx)?;
            let e = draft_expr(node.inner()[2], ctx)?;
            let either = &node.inner()[1..];
            if ctx.known.places.project && node.category == "lvalue" && either.iter().all(|n| is_text(*n)) {
                let to = types::map_cpp_type(node.plain_type(), ctx);
                if to.starts_with("[i8;") {
                    let text = |s: &str| if s.trim_start_matches(['(', '*']).starts_with("if ") { format!("&raw const {s}") } else { format!("{} as *const {to}", c_string(s, "*const i8")) };
                    return Ok(format!("(*(if {c} {{ {} }} else {{ {} }}))", text(&t), text(&e)));
                }
            }
            if node.category == "lvalue" && !either.iter().any(|n| is_text(*n)) {
                let place = |of: &str| if of.starts_with("{ ") { address(of, "T&") } else { format!("(&raw const {of}).cast_mut()") };
                return Ok(format!("(*(if {c} {{ {} }} else {{ {} }}))", place(&t), place(&e)));
            }
            Ok(format!("(if {c} {{ {t} }} else {{ {e} }})"))
        }
        "CallExpr" => {
            let kids = node.inner();
            let callee = kids.first().ok_or("empty CallExpr")?;
            if super::library::same_place(bare(callee)) && let [_, of] = kids {
                return draft_expr(of, ctx);
            }
            if kids.len() == 1 && let Some(limit) = super::library::limit(bare(callee), ctx) {
                return Ok(limit);
            }
            if let Some(done) = super::library::over(kids, node, ctx) {
                return done;
            }
            if let Some(made) = super::class::draft_made(bare(callee), &kids[1..], node, ctx) {
                return made;
            }
            let args = arguments(callee,&kids[1..],ctx)?;
            // Through a pointer to a function, which may be empty in C++ too.
            if bare(callee).refers().is_none_or(|r| !matches!(r.kind, "FunctionDecl" | "CXXMethodDecl")) && types::is_call(&types::map_cpp_type(callee.plain_type(), ctx)) {
                let call = format!("({}.unwrap())({})", draft_expr(callee, ctx)?, args.join(", "));
                return Ok(if gives_place(node) { format!("(*{call})") } else { call });
            }
            let callee_rs = match super::library::function(bare(callee), &kids[1..], Some(node), ctx) {
                Some(path) => return Ok(if gives_place(node) { format!("(*{path}({}))", args.join(", ")) } else { format!("{path}({})", args.join(", ")) }),
                None => draft_callee(callee, ctx)?,
            };
            let own = known::callee(callee).is_some_and(|id| ctx.known.places.value(id).is_some());
            Ok(if own && gives_place(node) { format!("(*{callee_rs}({}))", args.join(", ")) } else { format!("{callee_rs}({})", args.join(", ")) })
        }
        "CXXMemberCallExpr" => super::class::draft_member_call(node, ctx),
        "CXXOperatorCallExpr" => {
            let done = super::class::draft_operator_call(node, ctx)?;
            // `a = b = c`: Rust gives nothing for an assignment, C++ the place.
            if let [with, to, _] = node.inner() && let Some(op) = bare(with).refers().map(|r| r.name()).filter(|n| n.ends_with('=') && !matches!(*n, "operator==" | "operator!=" | "operator<=" | "operator>=")) {
                let to = draft_expr(to, ctx)?;
                if op != "operator=" && done.starts_with('{') && done.ends_with("; }") {
                    return Ok(format!("(*{{ {done}; &raw mut {to} }})"));
                }
                if !done.starts_with(&format!("{to} = ")) {
                    return Ok(done);
                }
                return Ok(format!("(*{{ {done}; &raw mut {to} }})"));
            }
            Ok(done)
        }
        "CXXConstructExpr" | "CXXTemporaryObjectExpr" => super::class::draft_construct(node, ctx),
        "CXXNewExpr" => super::class::draft_new(node, ctx),
        "CXXDeleteExpr" => super::class::draft_delete(node, ctx),
        "LambdaExpr" => templates::draft_lambda(node, ctx),
        "CXXThrowExpr" => super::dispatch::draft_throw(node, ctx),
        "AddrLabelExpr" => {
            let (_, _, arm) = ctx.gotos.get(node.name()).ok_or("address of a label of another block")?;
            Ok(format!("std::ptr::without_provenance_mut::<()>({arm})"))
        }
        "CXXDynamicCastExpr" if node.cast == "Dynamic" => super::dispatch::draft_dynamic(node, ctx),
        "InitListExpr" => {
            // std::array is an aggregate containing a single C array field.
            if types::strip_cv(node.plain_type()).starts_with("std::array<")
                && let [field] = node.inner()
                && field.plain_type().contains('[')
            {
                // Microsoft's has one place even then.
                if types::map_cpp_type(node.plain_type(), ctx).ends_with("; 0]") {
                    return Ok("[]".into());
                }
                if field.kind == "InitListExpr" {
                    return draft_expr(field, ctx);
                }
                if field.kind == "ImplicitValueInitExpr" {
                    return Ok(types::default_value_for(&types::map_cpp_type(node.plain_type(), ctx)));
                }
            }
            if let Some(record) = known::record_list(node, ctx)? {
                return Ok(record);
            }
            let ty = types::map_cpp_type(node.plain_type(), ctx);
            // `std::array<u8, 16> seed{f()}`
            if ty.starts_with('[') && let [one] = node.inner() && types::map_cpp_type(&types::strip_cv(one.plain_type()), ctx) == ty && bare(one).kind != "StringLiteral" && one.kind != "InitListExpr" {
                return draft_expr(one, ctx);
            }
            // `char id[5]{"0123"}`, `std::array<char16_t, 9>{u"ab"}`
            if ty.starts_with('[') && let [one] = node.inner() && bare(one).kind == "StringLiteral" && types::map_cpp_type(bare(one).plain_type(), ctx).starts_with('[') {
                let text = draft_value(one, ctx)?;
                let places = ty.trim_end_matches(']').rsplit(';').next().and_then(|n| n.trim().parse::<usize>().ok());
                let has = text.split(',').count();
                return Ok(match places {
                    Some(n) if n > has && text.starts_with('[') => format!("{}{}]", text.trim_end_matches(']'), ", 0".repeat(n - has)),
                    _ => text,
                });
            }
            if known::is_plain(&ty) && !ty.starts_with('[') {
                return match node.inner() {
                    [] => Ok(types::default_value_for(&ty)),
                    [one] => draft_expr(one, ctx),
                    _ => Err(format!("list of values for one number: {} is {ty}", node.plain_type())),
                };
            }
            // `std::vector<T> a{b}` where `b` is one already.
            if let [one] = node.inner() && ty.starts_with("Vec<") && types::map_cpp_type(&types::strip_cv(one.plain_type()), ctx) == ty {
                return draft_expr(one, ctx);
            }
            // `x{y}` for an enum, a text or an object of a library.
            if !ty.starts_with('[') && !ty.starts_with("Vec<") {
                let given = node.inner();
                return match given {
                    _ if given.iter().all(|k| k.kind == "ImplicitValueInitExpr") => Ok(types::default_value_for(&ty)),
                    [one] if types::map_cpp_type(one.plain_type(), ctx) == ty || known::is_plain(&ty) || matches!(ty.as_str(), "String" | "&'static str") => draft_expr(one, ctx),
                    _ if ty.starts_with(super::library::MODULE) => {
                        let args = given.iter().map(|k| draft_expr(k, ctx)).collect::<Result<Vec<_>, _>>()?;
                        Ok(super::library::construct(&ty, given, &args, ctx))
                    }
                    _ => Err("list of values for something unknown".into()),
                };
            }
            // A table with fewer values than places: first what the other places get, then the values.
            if let [rest, given @ ..] = node.part("array_filler") {
                let (elem, places) = ty.strip_prefix('[').and_then(|t| t.strip_suffix(']')).and_then(|t| t.rsplit_once(';'))
                    .and_then(|(e, n)| Some((e.trim(), n.trim().parse::<usize>().ok()?)))
                    .ok_or("table of unknown length")?;
                let rest = match rest.kind {
                    "ImplicitValueInitExpr" => types::default_value_for(elem),
                    _ => draft_expr(rest, ctx)?,
                };
                let mut elems = given.iter().map(|k| draft_value(k, ctx)).collect::<Result<Vec<_>, _>>()?;
                if elems.is_empty() && known::is_plain(elem) {
                    return Ok(format!("[{rest}; {places}]"));
                }
                if places <= 64 {
                    elems.resize(places.max(elems.len()), rest);
                    return Ok(format!("[{}]", elems.join(", ")));
                }
                let arms: String = elems.iter().enumerate().map(|(i, e)| format!("{i} => {e}, ")).collect();
                return Ok(format!("std::array::from_fn(|__i| match __i {{ {arms}_ => {rest} }})"));
            }
            let mut elems = Vec::new();
            for k in node.inner() {
                let value = draft_value(k, ctx)?;
                // The first one says the type of all.
                let elem = types::map_cpp_type(k.plain_type(), ctx);
                let turned = elem.starts_with("*const ") && !types::is_span(&elem) && types::map_cpp_type(bare(k).plain_type(), ctx).starts_with("*mut ");
                elems.push(if turned { format!("(({value}) as {elem})") } else { value });
            }
            Ok(format!("[{}]", elems.join(", ")))
        }
        "SizeOfPackExpr" => match ctx.pack {
            Some(count) if ctx.pack_names.contains(&node.name()) => Ok(format!("({count} as u64)")),
            _ => Err("sizeof... of a pack that is not known".into()),
        },
        "UnaryExprOrTypeTraitExpr" => {
            // Of a type, or of what has that type.
            let of = node.part("argType").first().or(node.inner().first()).ok_or("sizeof of what is not known")?;
            let ty = types::map_cpp_type(of.plain_type(), ctx);
            match node.name() {
                "alignof" | "__alignof" | "_Alignof" => Ok(format!("(std::mem::align_of::<{ty}>() as u64)")),
                "sizeof" => Ok(format!("(std::mem::size_of::<{ty}>() as u64)")),
                other => Err(format!("unsupported {other}")),
            }
        }
        "OffsetOfExpr" => known::offset_of(node, ctx),
        // The parameter of the template, then what stands for it here.
        "SubstNonTypeTemplateParmExpr" => draft_expr(node.inner().last().ok_or("empty SubstNonTypeTemplateParmExpr")?, ctx),
        "UserDefinedLiteral" => {
            let (callee, given) = node.inner().split_first().ok_or("empty UserDefinedLiteral")?;
            let name = draft_callee(callee, ctx)?;
            let args = arguments(callee, given, ctx)?;
            match (name.as_str(), args.as_slice()) {
                ("lit_sv", [text, ..]) => Ok(text.clone()),
                ("lit_s", [text, _]) => Ok(format!("String::from({text})")),
                ("lit_h" | "lit_min" | "lit_s" | "lit_ms" | "lit_us" | "lit_ns", [number]) if node.plain_type().contains("chrono") => {
                    let ty = types::map_cpp_type(node.plain_type(), ctx);
                    let (path, args) = ty.split_once('<').ok_or("a time without its unit")?;
                    let rep = args.split(',').next().unwrap_or("i64");
                    Ok(format!("{path}::<{args}(({number}) as {rep})"))
                }
                _ => Ok(format!("{name}({})", args.join(", "))),
            }
        }
        "DefaultArgExpr" | "CXXScalarValueInitExpr" | "ImplicitValueInitExpr" => {
            let ty = types::map_cpp_type(node.plain_type(), ctx);
            Ok(types::default_value_for(&ty))
        }
        other => Err(format!("unsupported C++ expr kind: {other}")),
    }
}

fn draft_callee<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    if matches!(node.kind, "ImplicitCastExpr" | "ParenExpr")
        && let Some(inner) = node.inner().first()
    {
        return draft_callee(inner, ctx);
    }
    if node.kind == "DeclRefExpr" {
        if let Some(r) = node.refers() {
            if matches!(r.name(), "__builtin_trap" | "abort") {
                return Ok("std::process::abort".into());
            }
            // A class that stands in a function. Its methods have no path that goes anywhere else.
            if let Some(class) = ctx.known.in_function(r) {
                return Ok(format!("{}::{}", ident(class.name()), super::class::method_name(r.id, r.name(), ctx)));
            }
            super::library::system(r, ctx);
            if let Some(path) = ctx.known.places.value(ctx.known.first(r.id)).or_else(|| ctx.known.places.value(r.id)) {
                return Ok(path.clone());
            }
            if let Some(tname) = ctx.template_names.get(r.id).filter(|_| !of_streams(r, ctx)) {
                return Ok(tname.clone());
            }
            if let Some(path) = super::library::function(node, &[], None, ctx) {
                return Ok(path); // only its name, as in `count_if(a, b, isdigit)`
            }
            return Ok(known::function_name(r.name()));
        }
    }
    draft_expr(node, ctx)
}
